use super::*;

impl Keychain {
    pub(super) fn choose_file(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(editor) = &self.editor else {
            return;
        };
        let draft = editor.label.clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.text(tr!("select_private_key")).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.label == draft)
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.import_file(path, window, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => {
                        this.error = Some(this.text(tr!("select_private_key_failed")));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn import_file(&mut self, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        if self.pending || self.editor.is_none() {
            return;
        }
        self.pending = true;
        self.error = None;
        let job = self.runtime.spawn_blocking(move || {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            Ok::<_, Error>((name, storage::read_import(&path)?))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await.map_err(Error::from).and_then(|result| result);
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending = false;
                match result {
                    Ok((name, secret)) => {
                        if let Some(editor) = &mut this.editor {
                            if editor.label.read(cx).value().trim().is_empty() {
                                editor.label.update(cx, |input, cx| {
                                    input.set_value(name.clone(), window, cx)
                                });
                            }
                            editor
                                .private_key
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            editor.imported = Some((name, secret));
                        }
                        this.schedule_save(window, cx);
                    }
                    Err(error) => this.set_error(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
