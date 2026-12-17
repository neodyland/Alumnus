use super::{Request, ipc};
use serde_json::{Value, json};
use std::{collections::HashMap, io};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

const CURRENT: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_LINE: u64 = 1024 * 1024;

fn tools() -> Value {
    let host = json!({"type":"string","description":"Exact id from hosts_list"});
    let path = json!({"type":"string","description":"Remote SFTP path"});
    let offset = json!({"type":"integer","minimum":0});
    let tool = |name, description, properties: Value, required: &[&str], read_only: bool| {
        json!({
            "name":name, "description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":true}
        })
    };
    json!({"tools":[
        tool("hosts_list", "List SSH hosts authorized in Alumnus. Optionally filter by name, address or vault.",
            json!({"query":{"type":"string"}}), &[], true),
        tool("ssh_exec", "Run a command with full SSH account privileges. No PTY, stdin or confirmation. Returns stdout, stderr, exit_code and truncated.",
            json!({"host":host,"command":{"type":"string","minLength":1}}), &["host","command"], false),
        tool("sftp_list", "List a remote directory. Pass next_offset for the next page of entries.",
            json!({"host":host,"path":path,"offset":offset}), &["host","path"], true),
        tool("sftp_read", "Read remote bytes as UTF-8 or base64. Offset and limit count bytes. Continue with next_offset.",
            json!({"host":host,"path":path,"offset":offset,"limit":{"type":"integer","minimum":1,"maximum":super::MAX_READ},"base64":{"type":"boolean"}}), &["host","path"], true)
    ]})
}

fn parse_tool(params: &Value) -> Option<Request> {
    let mut fields = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let args = fields.as_object_mut()?;
    if args.contains_key("tool") {
        return None;
    }
    args.insert("tool".into(), params.get("name")?.clone());
    serde_json::from_value(fields).ok()
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id,"error":{"code":code,"message":message}})
}

async fn respond(msg: Value) -> Value {
    let id = &msg["id"];
    let params = &msg["params"];
    let info = json!({"name":"alumnus","version":env!("CARGO_PKG_VERSION")});
    let version = &params["_meta"]["io.modelcontextprotocol/protocolVersion"];
    if !version.is_null() && version != CURRENT {
        let mut reply = error(id, -32022, "Unsupported protocol version");
        reply["error"]["data"] = json!({"supported":[CURRENT],"requested":version});
        return reply;
    }
    let mut result = match msg["method"].as_str() {
        Some("server/discover") => {
            json!({"supportedVersions":[CURRENT],"capabilities":{"tools":{}}})
        }
        Some("initialize") => {
            let legacy = params["protocolVersion"]
                .as_str()
                .filter(|v| LEGACY.contains(v))
                .unwrap_or(LEGACY[0]);
            json!({"protocolVersion":legacy,"capabilities":{"tools":{}},"serverInfo":info})
        }
        Some("ping") => json!({}),
        Some("tools/list") => tools(),
        Some("tools/call") => {
            let Some(request) = parse_tool(params) else {
                return error(id, -32602, "Unknown tool or invalid arguments");
            };
            match ipc::call(request).await {
                Ok(output) => {
                    json!({"content":[{"type":"text","text":output.to_string()}],"structuredContent":output,"isError":false})
                }
                Err(message) => json!({"content":[{"type":"text","text":message}],"isError":true}),
            }
        }
        _ => return error(id, -32601, "Method not found"),
    };
    if version == CURRENT {
        result["_meta"] = json!({"io.modelcontextprotocol/serverInfo":info});
    }
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

pub(super) async fn serve() -> io::Result<()> {
    let mut input = BufReader::new(tokio::io::stdin());
    let (tx, mut rx) = mpsc::channel::<Value>(8);
    let reader = tokio::spawn(async move {
        loop {
            let mut bytes = Vec::new();
            let len = (&mut input)
                .take(MAX_LINE)
                .read_until(b'\n', &mut bytes)
                .await?;
            if len == 0 {
                return Ok(());
            }
            if len as u64 == MAX_LINE {
                return Err(io::Error::other("MCP request too large"));
            }
            if bytes.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            if tx
                .send(serde_json::from_slice(&bytes).unwrap_or_default())
                .await
                .is_err()
            {
                return Ok(());
            }
        }
    });
    let mut output = tokio::io::stdout();
    let mut active = HashMap::<Value, CancellationToken>::new();
    let mut tasks = tokio::task::JoinSet::new();
    let mut eof = false;
    while !eof || !tasks.is_empty() {
        let reply = tokio::select! {
            msg = rx.recv(), if !eof => {
                let Some(msg) = msg else { eof = true; continue; };
                let id = &msg["id"];
                if msg.is_null() { error(id,-32700,"Parse error") }
                else if msg["jsonrpc"] != "2.0" || !msg["method"].is_string() { error(id,-32600,"Invalid request") }
                else if msg.get("id").is_none() {
                    if msg["method"] == "notifications/cancelled" && let Some(token) = active.get(&msg["params"]["requestId"]) { token.cancel(); }
                    continue;
                } else if !id.is_string() && !id.is_number() || active.contains_key(id) {
                    error(id,-32600,"Invalid or duplicate request id")
                } else if active.len() >= 16 { error(id,-32000,"Too many pending requests") }
                else {
                    let token = CancellationToken::new();
                    let id = id.clone();
                    active.insert(id.clone(),token.clone());
                    tasks.spawn(async move {
                        let response = tokio::select! {
                            _ = token.cancelled() => None,
                            reply = respond(msg) => Some(reply),
                        };
                        (id,response)
                    });
                    continue;
                }
            }
            task = tasks.join_next(), if !tasks.is_empty() => {
                let (id, reply) = task.expect("pending requests").map_err(io::Error::other)?;
                active.remove(&id);
                let Some(reply) = reply else { continue; };
                reply
            }
        };
        let mut data = serde_json::to_vec(&reply)?;
        data.push(b'\n');
        output.write_all(&data).await?;
        output.flush().await?;
    }
    reader.await.map_err(io::Error::other)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn supports_both_discovery_protocols() {
        let legacy = respond(
            json!({"id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        )
        .await;
        assert_eq!(legacy["result"]["protocolVersion"], "2025-06-18");
        let current = respond(json!({"id":2,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":CURRENT}}})).await;
        assert_eq!(current["result"]["supportedVersions"][0], CURRENT);
        assert_eq!(tools()["tools"].as_array().unwrap().len(), 4);
    }
    #[test]
    fn cannot_override_a_tool_via_arguments() {
        assert!(parse_tool(&json!({"name":"hosts_list","arguments":{"tool":"ssh_exec","host":"x","command":"x"}})).is_none());
        assert!(
            parse_tool(&json!({"name":"ssh_exec","arguments":{"host":"x","command":"true"}}))
                .is_some()
        );
    }
}
