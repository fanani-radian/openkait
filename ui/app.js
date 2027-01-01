"use strict";

const element = (id) => document.getElementById(id);
const initialToken = location.hash.slice(1);
if (initialToken) {
  sessionStorage.setItem("openkait-session", initialToken);
  history.replaceState(null, "", location.pathname);
}
const token = initialToken || sessionStorage.getItem("openkait-session");
const defaultProfile = {
  id: "sales",
  name: "Sales Admin",
  instruction: "You help a sales team. Summarize the inquiry, list missing details, and draft a follow-up for human review. Never invent prices, stock, or delivery dates. Reply in the user's language.",
  messages: [],
};
let workspace;
let busy = false;
let editing;
const active = () => workspace.profiles.find((profile) => profile.id === workspace.active);

async function api(path, method = "GET", body) {
  const response = await fetch(path, {
    method,
    headers: {
      "X-OpenKAIT-Session": token || "",
      "Content-Type": "application/json",
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (response.status === 401) throw new Error("Open this workspace from the OpenKAIT app.");
  if (!response.ok) throw new Error((await response.text()) || "The request failed.");
  return response;
}

async function save() {
  await api("/api/workspace", "PUT", workspace);
  workspace.revision += 1;
}
const status = (message) => { element("status").textContent = message; };

function setBusy(value) {
  busy = value;
  for (const id of ["edit", "new", "send", "message", "show-agents", "show-model", "show-chat"]) {
    element(id).disabled = value;
  }
  for (const button of element("profiles").querySelectorAll("button")) {
    button.disabled = value;
  }
}

function render() {
  element("title").textContent = active().name;
  element("profiles").replaceChildren();
  for (const profile of workspace.profiles) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = profile.name;
    button.setAttribute("aria-current", String(profile.id === workspace.active));
    button.disabled = busy;
    button.addEventListener("click", async () => {
      if (profile.id === workspace.active) return;
      const before = workspace.active;
      workspace.active = profile.id;
      setBusy(true);
      status("");
      try {
        await save();
        element("agents").close();
      } catch (error) {
        workspace.active = before;
        status(error.message);
      } finally {
        setBusy(false);
        render();
      }
    });
    element("profiles").append(button);
  }
  renderMessages(active().messages);
}

function renderMessages(messages) {
  const list = element("messages");
  list.replaceChildren();
  element("welcome").hidden = messages.length > 0;
  element("folder-shortcut").hidden = messages.length === 0;
  for (const message of messages) {
    const card = document.createElement("article");
    card.className = message.role;
    const name = document.createElement("strong");
    name.textContent = message.role === "user" ? "You" : active().name;
    card.append(name, document.createTextNode(message.content));
    list.append(card);
  }
  list.scrollTop = list.scrollHeight;
}

function openEditor(profile) {
  editing = profile;
  element("name").value = profile?.name || "";
  element("instruction").value = profile?.instruction || "";
  element("editor").showModal();
}

for (const button of document.querySelectorAll("[data-close]")) {
  button.addEventListener("click", () => element(button.dataset.close).close());
}
element("show-agents").addEventListener("click", () => element("agents").showModal());
for (const id of ["new", "edit"]) {
  element(id).addEventListener("click", () => {
    element("agents").close();
    openEditor(id === "edit" ? active() : undefined);
  });
}

function showModel() {
  element("provider").showModal();
  element("model").focus();
}

element("show-model").addEventListener("click", showModel);
element("show-chat").addEventListener("click", () => {
  if (element("model").value.trim()) element("message").focus();
  else showModel();
});
element("model-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const model = element("model").value.trim();
  const base_url = element("base").value.trim();
  if (!model || !base_url) return;
  const previous = workspace.model_connection;
  workspace.model_connection = { base_url, model };
  element("provider").close();
  setBusy(true);
  status("");
  try {
    await save();
  } catch (error) {
    workspace.model_connection = previous;
    status(error.message);
  } finally {
    setBusy(false);
    element("message").focus();
  }
});
element("profile-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const name = element("name").value.trim();
  const instruction = element("instruction").value.trim();
  if (!name || !instruction) return;
  const previous = workspace;
  const profile = { id: crypto.randomUUID(), messages: [], ...editing, name, instruction };
  workspace = {
    ...previous,
    active: profile.id,
    profiles: editing
      ? workspace.profiles.map((item) => item.id === profile.id ? profile : item)
      : [...workspace.profiles, profile],
  };
  element("editor").close();
  setBusy(true);
  status("");
  try {
    await save();
  } catch (error) {
    workspace = previous;
    status(error.message);
  } finally {
    setBusy(false);
    render();
  }
});

async function readChat(response, onText) {
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let completed = false;
  try {
    while (!completed) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let boundary;
      while ((boundary = /\r?\n\r?\n/.exec(buffer))) {
        const frame = buffer.slice(0, boundary.index);
        buffer = buffer.slice(boundary.index + boundary[0].length);
        const data = frame.split(/\r?\n/).filter((line) => line.startsWith("data:"))
          .map((line) => line.slice(5).trimStart()).join("\n");
        if (!data) continue;
        if (data === "[DONE]") {
          completed = true;
          break;
        }
        const event = JSON.parse(data);
        if (event.error) throw new Error("The provider returned an error during generation.");
        const text = event.choices?.[0]?.delta?.content;
        if (typeof text === "string" && text) onText(text);
      }
    }
  } finally {
    await reader.cancel().catch(() => {});
  }
  if (!completed) throw new Error("The stream ended before the provider finished.");
}

element("composer").addEventListener("submit", async (event) => {
  event.preventDefault();
  if (busy) return;
  const input = element("message");
  const content = input.value.trim();
  const base = element("base").value.trim();
  const model = element("model").value.trim();
  if (!content) return;
  if (!base || !model) {
    showModel();
    return;
  }
  const profile = active();
  const messages = [...profile.messages, { role: "user", content }];
  const answer = { role: "assistant", content: "" };
  setBusy(true);
  status("Generating…");
  renderMessages(messages);
  try {
    const response = await api("/api/chat", "POST", {
      base_url: base,
      model,
      api_key: element("key").value,
      instruction: profile.instruction,
      messages,
    });
    await readChat(response, (text) => {
      answer.content += text;
      renderMessages([...messages, answer]);
    });
    if (!answer.content) throw new Error("The model did not return a text reply.");
    profile.messages = [...messages, answer];
    input.value = "";
    try {
      await save();
      status("");
    } catch (error) {
      status("Reply is visible but could not be saved. " + error.message);
    }
  } catch (error) {
    renderMessages(profile.messages);
    status(error.message);
  } finally {
    setBusy(false);
    input.focus();
  }
});

async function initialize() {
  setBusy(true);
  try {
    const response = await api("/api/workspace");
    workspace = (await response.json()) || { revision: 0, active: defaultProfile.id, profiles: [defaultProfile] };
    if (workspace.model_connection) {
      element("base").value = workspace.model_connection.base_url;
      element("model").value = workspace.model_connection.model;
    }
    setBusy(false);
    render();
    window.ipc?.postMessage(JSON.stringify({ command: "workspace_ready", token }));
  } catch (error) {
    status(error.message);
  }
}
initialize();

let folderPaths = {};
const canPickFolders = typeof window.ipc?.postMessage === "function";
let folderBusy = false;
function setFolderBusy(value) {
  folderBusy = value;
  element("folder-sample").disabled = value;
  element("folder-run").disabled = value || !folderPaths.source || !folderPaths.output;
  for (const button of document.querySelectorAll("[data-pick]")) {
    button.disabled = value;
  }
}

function folderStatus(message) {
  element("folder-status").textContent = message;
}

async function refreshFolders() {
  try {
    folderPaths = await (await api("/api/folders")).json();
    element("folder-source").textContent = folderPaths.source || "Choose your input folder";
    element("folder-output").textContent = folderPaths.output || "Choose where to save copies";
  } catch (error) {
    folderStatus(error.message);
  } finally {
    setFolderBusy(false);
  }
}

for (const id of ["show-folders", "folder-shortcut"]) {
  element(id).addEventListener("click", () => {
    element("folder-demo").showModal();
    if (canPickFolders && !folderBusy) {
      setFolderBusy(true);
      refreshFolders();
    }
  });
}
if (canPickFolders) {
  element("folder-options").hidden = false;
  element("folder-run").hidden = false;
  for (const button of document.querySelectorAll("[data-pick]")) {
    button.addEventListener("click", () => {
      setFolderBusy(true);
      folderStatus("");
      element("folder-result").hidden = true;
      window.ipc.postMessage(JSON.stringify({ command: "pick_folder", token, slot: button.dataset.pick }));
    });
  }
  window.addEventListener("openkait-folder-picked", refreshFolders);
}

function listInto(id, lines) {
  const list = element(id);
  list.replaceChildren();
  for (const line of lines) {
    const entry = document.createElement("li");
    entry.textContent = line;
    list.append(entry);
  }
}

async function organize(sample) {
  setFolderBusy(true);
  folderStatus(sample ? "Creating and organizing sample PDFs…" : "Organizing PDFs…");
  element("folder-result").hidden = true;
  try {
    const response = await api(sample ? "/api/folders/sample" : "/api/folders", "POST");
    const report = await response.json();
    const counts = [];
    if (report.copied) counts.push(report.copied + (report.copied === 1 ? " PDF copied" : " PDFs copied"));
    if (report.skipped) counts.push(report.skipped + " skipped because the output already exists");
    if (report.failed) counts.push(report.failed + " could not be copied");
    folderStatus(counts.length ? counts.join(" · ") : "No PDFs found in this folder.");
    element("folder-destination").textContent = report.paths.output;
    listInto("folder-files", report.examples);
    listInto("folder-errors", report.errors);
    element("folder-result").hidden = counts.length === 0;
  } catch (error) {
    folderStatus(error.message);
  } finally {
    setFolderBusy(false);
  }
}

element("folder-sample").addEventListener("click", () => organize(true));
element("folder-run").addEventListener("click", () => organize(false));
