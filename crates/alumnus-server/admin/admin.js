"use strict";

const unlock = document.querySelector("#unlock");
const unlockForm = document.querySelector("#unlock-form");
const keyField = document.querySelector("#admin-key");
const consoleView = document.querySelector("#console");
const settingsForm = document.querySelector("#settings");
const fields = settingsForm.elements;
const unlockStatus = document.querySelector("#unlock-status");
const saveStatus = document.querySelector("#save-status");
const lock = document.querySelector("#lock");
const createUser = document.querySelector("#create-user");
const resetPassword = document.querySelector("#reset-password");
const resetLabel = document.querySelector("#reset-password-label");
const cancelReset = document.querySelector("#cancel-password-reset");
const users = document.querySelector("#users");
const userStatus = document.querySelector("#user-status");
const pages = document.querySelectorAll("nav [data-page]");
const directory = document.querySelector("#directory");
const search = document.querySelector("#directory-search");
const directoryStatus = document.querySelector("#directory-status");
const directoryList = document.querySelector("#directory-list");
const refresh = document.querySelector("#refresh-directory");
const more = document.querySelector("#directory-more");
const pageSize = 25;
let directoryData;
let limit = pageSize;
let key = "";
let generation = 0;

function isCurrent(session) {
  return generation === session && key !== "";
}

function announce(element, message, error = false) {
  element.textContent = message;
  element.dataset.error = String(error);
}

async function request(path, method, body) {
  const response = await fetch(path, {
    method,
    cache: "no-store",
    credentials: "omit",
    headers: { Authorization: `Bearer ${key}`, "Content-Type": "application/json" },
    body: body ? JSON.stringify(body) : undefined
  });
  if (!response.ok) {
    const message = response.headers.get("Content-Type")?.includes("application/json")
      ? (await response.json()).message
      : await response.text();
    throw new Error(message);
  }
  return response.status === 204 ? null : response.json();
}

function display(data) {
  showStatus("#database-status", data.database_ready, "Unavailable");
  showStatus("#desktop-status", data.desktop_ready, "Setup required");
  for (const [name, value] of Object.entries(data.identity)) {
    fields.namedItem(name).value = Array.isArray(value) ? value.join(" ") : value ?? "";
  }
}

function showStatus(selector, ready, unavailable) {
  const status = document.querySelector(selector);
  status.textContent = ready ? "Ready" : unavailable;
  status.dataset.ready = String(ready);
}

async function refreshDesktopStatus(session) {
  const settings = await request("admin/settings", "GET");
  if (isCurrent(session)) showStatus("#desktop-status", settings.desktop_ready, "Setup required");
}

function selectPage(page) {
  const selected = document.querySelector(`nav [data-page="${page}"]`);
  for (const button of pages) {
    if (button === selected) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  for (const section of document.querySelectorAll(".workspace > section")) {
    section.hidden = section.id !== selected.getAttribute("aria-controls");
  }
  if (directory.hidden) return;
  const teams = page === "teams";
  directory.dataset.page = page;
  document.querySelector("#directory-heading").textContent = selected.textContent;
  document.querySelector("#directory-description").textContent = teams
    ? "Select an active or archived team to see its members and their roles."
    : "Accounts that have used this sync server. Each user is identified by their OIDC subject and issuer.";
  search.placeholder = teams ? "Search by team, ID or member" : "Search by subject, issuer or team";
  search.setAttribute("aria-label", search.placeholder);
  search.value = "";
  loadDirectory();
}

for (const button of pages) {
  button.addEventListener("click", () => selectPage(button.dataset.page));
}

function indexDirectory(data) {
  const usersById = new Map(data.users.map(user => [user.id, user]));
  const teamsById = new Map(data.teams.map(team => [team.id, team]));
  for (const user of data.users) {
    user.title = user.local_username ?? user.subject;
    user.subtitle = user.local_username === null ? user.issuer : "Local user";
    user.links = [];
  }
  for (const team of data.teams) {
    team.title = team.name;
    team.subtitle = team.id;
    team.links = [];
  }
  for (const { user_id, team_id, role } of data.memberships) {
    const user = usersById.get(user_id);
    const team = teamsById.get(team_id);
    user.links.push({ entry: team, role });
    team.links.push({ entry: user, role });
  }
  return { teams: data.teams, "oidc-users": data.users.filter(user => user.local_username === null) };
}

function directoryLabel(entry) {
  const label = document.createElement("span");
  label.className = "directory-name";
  label.textContent = entry.title;
  if (entry.archived) {
    const archived = document.createElement("span");
    archived.className = "archived";
    archived.textContent = "Archived";
    label.append(archived);
  }
  const subtitle = document.createElement("small");
  subtitle.textContent = entry.subtitle;
  label.append(subtitle);
  return label;
}

function directoryRow(entry, noun) {
  const row = document.createElement("li");
  const details = document.createElement("details");
  const summary = document.createElement("summary");
  const count = document.createElement("span");
  count.className = "directory-count";
  count.textContent = `${entry.links.length} ${noun}${entry.links.length === 1 ? "" : "s"}`;
  summary.append(directoryLabel(entry), count);
  details.append(summary);
  details.addEventListener("toggle", () => {
    if (!details.open || details.childElementCount > 1) return;
    if (!entry.links.length) {
      const empty = document.createElement("p");
      empty.className = "directory-empty";
      empty.textContent = `No ${noun}s.`;
      details.append(empty);
      return;
    }
    const list = document.createElement("ul");
    list.className = "directory-members";
    for (const link of entry.links) {
      const item = document.createElement("li");
      item.className = "directory-line";
      const role = document.createElement("span");
      role.className = "directory-role";
      role.textContent = link.role;
      item.append(directoryLabel(link.entry), role);
      list.append(item);
    }
    details.append(list);
  });
  row.append(details);
  return row;
}

function renderDirectory(append = false) {
  if (!directoryData) return;
  const page = directory.dataset.page;
  const teams = page === "teams";
  const entries = directoryData[page];
  const term = search.value.trim().toLowerCase();
  const matches = entry => entry.title.toLowerCase().includes(term) || entry.subtitle.toLowerCase().includes(term);
  const results = term ? entries.filter(entry => matches(entry) || entry.links.some(link => matches(link.entry))) : entries;
  if (!append) {
    limit = pageSize;
    directoryList.replaceChildren();
  }
  for (const entry of results.slice(directoryList.childElementCount, limit)) {
    directoryList.append(directoryRow(entry, teams ? "member" : "team"));
  }
  more.hidden = limit >= results.length;
  const status = entries.length === 0 ? (teams ? "No teams yet." : "No OIDC users yet.")
    : results.length ? `Showing ${directoryList.childElementCount} of ${results.length}` : "No matches.";
  announce(directoryStatus, status);
}

async function loadDirectory() {
  if (refresh.disabled) return;
  const session = generation;
  refresh.disabled = true;
  more.hidden = true;
  directoryData = null;
  directoryList.replaceChildren();
  announce(directoryStatus, "Loading…");
  try {
    const data = await request("admin/directory", "GET");
    if (!isCurrent(session)) return;
    directoryData = indexDirectory(data);
    renderDirectory();
  } catch (error) {
    if (isCurrent(session)) announce(directoryStatus, error.message, true);
  } finally {
    if (isCurrent(session)) refresh.disabled = false;
  }
}

refresh.addEventListener("click", loadDirectory);
search.addEventListener("input", () => renderDirectory());
more.addEventListener("click", () => {
  limit += pageSize;
  renderDirectory(true);
});

async function showUsers(session) {
  const accounts = await request("admin/users", "GET");
  if (!isCurrent(session)) return;
  users.replaceChildren(...accounts.map(({ id, username, disabled }) => {
    const row = document.createElement("li");
    const name = document.createElement("span");
    name.textContent = disabled ? `${username} (disabled)` : username;
    const reset = document.createElement("button");
    reset.type = "button";
    reset.className = "secondary";
    reset.textContent = "Reset password";
    reset.addEventListener("click", () => {
      resetPassword.reset();
      resetPassword.dataset.user = id;
      resetLabel.textContent = `New password for ${username}`;
      resetPassword.hidden = false;
      resetPassword.elements.namedItem("password").focus();
    });
    const toggle = document.createElement("button");
    toggle.type = "button";
    toggle.className = "secondary";
    toggle.textContent = disabled ? "Enable" : "Disable";
    toggle.setAttribute("aria-label", `${toggle.textContent} ${username}`);
    toggle.addEventListener("click", async () => {
      if (!isCurrent(session)) return;
      if (!disabled && !window.confirm(`Disable ${username} and sign out their active sessions?`)) return;
      toggle.disabled = true;
      try {
        await request(`admin/users/${encodeURIComponent(id)}/disabled`, "PUT", { disabled: !disabled });
        if (!isCurrent(session)) return;
        await refreshDesktopStatus(session);
        if (!isCurrent(session)) return;
        await showUsers(session);
        if (!isCurrent(session)) return;
        announce(userStatus, disabled ? "User enabled." : "User disabled. Previous sessions were signed out.");
      } catch (error) {
        if (isCurrent(session)) announce(userStatus, error.message, true);
      } finally {
        toggle.disabled = false;
      }
    });
    const actions = document.createElement("div");
    actions.className = "user-actions";
    actions.append(reset, toggle);
    row.append(name, actions);
    return row;
  }));
}

function closePasswordReset() {
  resetPassword.reset();
  resetPassword.hidden = true;
  delete resetPassword.dataset.user;
}

async function submitUserForm(event, path, method, message) {
  event.preventDefault();
  const session = generation;
  const form = event.currentTarget;
  const values = Object.fromEntries(new FormData(form));
  const button = event.submitter;
  if (button) button.disabled = true;
  announce(userStatus, "Saving…");
  try {
    await request(path, method, values);
    if (!isCurrent(session)) return;
    form.reset();
    if (form === resetPassword) closePasswordReset();
    await refreshDesktopStatus(session);
    if (!isCurrent(session)) return;
    await showUsers(session);
    if (isCurrent(session)) announce(userStatus, message);
  } catch (error) {
    if (isCurrent(session)) announce(userStatus, error.message, true);
  } finally {
    if (button && generation === session) button.disabled = false;
  }
}

createUser.addEventListener("submit", (event) => {
  submitUserForm(event, "admin/users", "POST", "User created.");
});
resetPassword.addEventListener("submit", (event) => {
  const id = resetPassword.dataset.user;
  submitUserForm(event, `admin/users/${encodeURIComponent(id)}/password`, "PUT", "Password reset. Previous sessions were signed out.");
});
cancelReset.addEventListener("click", closePasswordReset);

unlockForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  const session = ++generation;
  key = keyField.value.trim();
  const button = event.submitter;
  if (button) button.disabled = true;
  announce(unlockStatus, "Opening console…");
  try {
    const data = await request("admin/settings", "GET");
    if (!isCurrent(session)) return;
    display(data);
    unlock.hidden = true;
    keyField.value = "";
    consoleView.hidden = false;
    lock.hidden = false;
    selectPage(data.identity.issuer ? "oidc-users" : "local-users");
    document.querySelector("nav [aria-current]").focus();
    if (data.database_ready) showUsers(session).catch((error) => {
      if (isCurrent(session)) announce(userStatus, error.message, true);
    });
  } catch (error) {
    if (generation !== session) return;
    key = "";
    announce(unlockStatus, error.message, true);
  } finally {
    if (button && generation === session) button.disabled = false;
  }
});

settingsForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  const session = generation;
  const values = Object.fromEntries(new FormData(settingsForm));
  for (const name of Object.keys(values)) values[name] = values[name].trim();
  for (const name of ["jwks_url", "audience", "resource"]) values[name] ||= null;
  values.scopes = values.scopes.split(/\s+/).filter(Boolean);
  const button = event.submitter;
  if (button) button.disabled = true;
  announce(saveStatus, "Checking the identity provider…");
  try {
    const data = await request("admin/settings", "PUT", values);
    if (!isCurrent(session)) return;
    display(data);
    announce(saveStatus, data.desktop_ready ? "Saved. Desktop sign-in is ready." : "Saved. Desktop sign-in requires setup.");
  } catch (error) {
    if (isCurrent(session)) announce(saveStatus, error.message, true);
  } finally {
    if (button && generation === session) button.disabled = false;
  }
});

lock.addEventListener("click", () => {
  generation++;
  key = "";
  for (const button of consoleView.querySelectorAll('button[type="submit"]')) button.disabled = false;
  settingsForm.reset();
  createUser.reset();
  closePasswordReset();
  resetLabel.textContent = "New password";
  directoryData = null;
  directoryList.replaceChildren();
  search.value = "";
  refresh.disabled = false;
  announce(directoryStatus, "");
  users.replaceChildren();
  announce(userStatus, "");
  announce(saveStatus, "");
  announce(unlockStatus, "");
  consoleView.hidden = true;
  lock.hidden = true;
  unlock.hidden = false;
  keyField.focus();
});
