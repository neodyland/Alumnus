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
    createUser.elements.namedItem("username").focus();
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
  users.replaceChildren();
  announce(userStatus, "");
  announce(saveStatus, "");
  announce(unlockStatus, "");
  consoleView.hidden = true;
  lock.hidden = true;
  unlock.hidden = false;
  keyField.focus();
});
