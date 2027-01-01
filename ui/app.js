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
  if (!response.ok) {
    const error = new Error((await response.text()) || "The request failed.");
    error.status = response.status;
    throw error;
  }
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
  const tools = element("enable-tools").checked;
  const base_url = element("base").value.trim();
  if (!model || !base_url) return;
  const previous = workspace.model_connection;
  workspace.model_connection = { base_url, model, tools };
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

async function readChat(response, onText, onReceipt) {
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
        if (event.error) throw new Error(typeof event.error === "string" ? event.error : "The provider returned an error during generation.");
        if (event.approval) return event.approval;
        if (event.done) {
          completed = true;
          break;
        }
        if (event.report || event.receipt) onReceipt(event.report, event.receipt);
        const text = event.text ?? event.choices?.[0]?.delta?.content;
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
  let answer = "";
  let hasToolReceipt = false;
  const addReply = () => {
    if (answer.trim()) messages.push({ role: "assistant", content: answer });
    answer = "";
  };
  const onText = (text) => {
    answer += text;
    renderMessages([...messages, { role: "assistant", content: answer }]);
  };
  const onReceipt = (report, message) => {
    hasToolReceipt = true;
    const content = report
      ? [summarizeFolders(report), "Saved to " + report.paths.output, ...report.examples, ...report.errors].join("\n")
      : message;
    messages.push({ role: "assistant", content, local_only: true });
    renderMessages(messages);
  };
  setBusy(true);
  status("Generating…");
  renderMessages(messages);
  try {
    const api_key = element("key").value;
    const useTools = element("enable-tools").checked;
    let response = await api(useTools ? "/api/agent" : "/api/chat", "POST", {
      base_url: base,
      model,
      api_key,
      instruction: profile.instruction,
      messages,
    });
    let approval;
    while ((approval = await readChat(response, onText, onReceipt))) {
      addReply();
      renderMessages(messages);
      status("");
      for (;;) {
        const decision = await confirmTool();
        status(decision.action === "decline" ? "Generating…" : "Running PDF organizer…");
        try {
          response = await api("/api/agent/" + encodeURIComponent(approval), "POST", { ...decision, api_key });
          break;
        } catch (error) {
          if (error.status !== 409) throw error;
          status(error.message);
        }
      }
    }
    addReply();
    if (!hasToolReceipt && messages.at(-1).role !== "assistant") throw new Error("The model did not return a text reply.");
    await persistChat();
    status("");
  } catch (error) {
    if (hasToolReceipt) {
      await persistChat().catch(() => {});
    }
    renderMessages(profile.messages);
    status(error.message);
  } finally {
    setBusy(false);
    input.focus();
  }

  async function persistChat() {
    profile.messages = messages;
    input.value = "";
    await save();
  }
});

let approveTool;
function confirmTool() {
  element("tool-approval").hidden = false;
  element("review-tool").focus();
  return new Promise((resolve) => { approveTool = resolve; });
}

function answerTool(decision) {
  const resolve = approveTool;
  approveTool = undefined;
  element("tool-approval").hidden = true;
  if (element("folder-demo").open) element("folder-demo").close();
  resolve(decision);
}

element("review-tool").addEventListener("click", () => openFolders(true));
element("decline-tool").addEventListener("click", () => answerTool({ action: "decline" }));

async function initialize() {
  setBusy(true);
  try {
    const response = await api("/api/workspace");
    workspace = (await response.json()) || { revision: 0, active: defaultProfile.id, profiles: [defaultProfile] };
    if (workspace.model_connection) {
      element("base").value = workspace.model_connection.base_url;
      element("model").value = workspace.model_connection.model;
      element("enable-tools").checked = workspace.model_connection.tools !== false;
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

let folderApproval = false;
function openFolders(forApproval = false) {
  folderApproval = forApproval;
  folderStatus("");
  element("folder-result").hidden = true;
  element("folder-sample").textContent = forApproval ? "Run with sample files" : "Try with sample files";
  element("folder-run").textContent = forApproval ? "Run with selected folders" : "Organize my PDFs";
  element("folder-demo").showModal();
  if (canPickFolders && !folderBusy) {
    setFolderBusy(true);
    refreshFolders();
  }
}
for (const id of ["show-folders", "folder-shortcut"]) {
  element(id).addEventListener("click", () => openFolders());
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

function summarizeFolders(report) {
  const counts = [];
  if (report.copied) counts.push(report.copied + (report.copied === 1 ? " PDF copied" : " PDFs copied"));
  if (report.skipped) counts.push(report.skipped + " skipped because the output already exists");
  if (report.failed) counts.push(report.failed + " could not be copied");
  return counts.length ? counts.join(" · ") : "No PDFs found in this folder.";
}

async function organize(sample) {
  if (folderApproval) {
    answerTool(sample ? { action: "sample" } : { action: "organize", paths: folderPaths });
    return;
  }
  setFolderBusy(true);
  folderStatus(sample ? "Creating and organizing sample PDFs…" : "Organizing PDFs…");
  element("folder-result").hidden = true;
  try {
    const response = await api(sample ? "/api/folders/sample" : "/api/folders", "POST");
    const report = await response.json();
    folderStatus(summarizeFolders(report));
    element("folder-destination").textContent = report.paths.output;
    listInto("folder-files", report.examples);
    listInto("folder-errors", report.errors);
    element("folder-result").hidden = !(report.copied || report.skipped || report.failed);
  } catch (error) {
    folderStatus(error.message);
  } finally {
    setFolderBusy(false);
  }
}

element("folder-sample").addEventListener("click", () => organize(true));
element("folder-run").addEventListener("click", () => organize(false));
