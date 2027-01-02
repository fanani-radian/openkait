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

const currentThread = () => workspace.threads.find((thread) => thread.id === workspace.active_thread);
let runStatus = "";
let runTitle = "";
let jobContext;

function newThread(profileId, messages = []) {
  return { id: crypto.randomUUID(), profile_id: profileId, messages };
}

function selectThread(draft, thread) {
  return { ...draft, active: thread.profile_id, active_thread: thread.id };
}

function withThreadFor(draft, profileId) {
  const saved = draft.threads.find((thread) => thread.profile_id === profileId);
  if (saved) return selectThread(draft, saved);
  const thread = newThread(profileId);
  return selectThread({ ...draft, threads: [thread, ...draft.threads] }, thread);
}

function upgradeChats(saved) {
  if (saved.threads?.length) return saved;
  const threads = saved.profiles.filter((profile) => profile.messages.length)
    .map((profile) => newThread(profile.id, profile.messages));
  const profiles = saved.profiles.map((profile) => ({ ...profile, messages: [] }));
  return withThreadFor({ ...saved, profiles, threads }, saved.active);
}

function titleFor(thread) {
  const first = thread.messages.find((message) => message.role === "user");
  return first?.content.trim().replace(/\s+/g, " ") || "New chat";
}

function closeSidebar() {
  element("activity").classList.remove("is-open");
  element("show-activity").setAttribute("aria-expanded", "false");
}

let activeView = "inbox";

function showView(view) {
  activeView = view;
  document.body.dataset.view = view;
  for (const name of ["inbox", "chat", "jobs", "routines", "first-run"]) {
    element("view-" + name).hidden = name !== view;
  }
  for (const button of document.querySelectorAll("[data-workspace-nav] [data-view]")) {
    if (button.dataset.view === view) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  closeSidebar();
}

for (const button of document.querySelectorAll("[data-view]")) {
  button.addEventListener("click", () => showView(button.dataset.view));
}
function applyTheme(dark) {
  document.documentElement.dataset.theme = dark ? "dark" : "light";
  for (const id of ["theme-toggle", "mobile-theme"]) {
    const toggle = element(id);
    toggle.setAttribute("aria-pressed", String(dark));
    toggle.textContent = dark ? "Light theme" : "Dark theme";
  }
}
applyTheme(localStorage.getItem("openkait-theme") === "dark");
async function toggleTheme() {
  if (!workspace || busy) return;
  const previous = workspace.theme;
  const dark = document.documentElement.dataset.theme !== "dark";
  workspace.theme = dark ? "dark" : "light";
  applyTheme(dark);
  setBusy(true);
  try {
    await save();
    localStorage.setItem("openkait-theme", workspace.theme);
  } catch (error) {
    workspace.theme = previous;
    applyTheme(previous === "dark");
    status(error.message);
  } finally {
    setBusy(false);
  }
}
for (const id of ["theme-toggle", "mobile-theme"]) element(id).addEventListener("click", toggleTheme);
showView("inbox");

function renderThreads() {
  const list = element("thread-list");
  list.replaceChildren();
  const attention = element("attention-list");
  attention.replaceChildren();
  if (!workspace) return;
  const query = element("chat-search").value.trim().toLowerCase();
  const activeThread = currentThread();
  const items = runStatus ? [activeThread, ...workspace.threads.filter((thread) => thread !== activeThread)] : workspace.threads;
  for (const thread of items) {
    const profile = workspace.profiles.find((item) => item.id === thread.profile_id);
    const current = thread === activeThread;
    if (!thread.messages.length && !(current && runStatus)) continue;
    const title = (current && runTitle) || titleFor(thread);
    if (query && ![title, profile.name].some((value) => value.toLowerCase().includes(query)) && !(current && runStatus)) continue;
    const button = document.createElement("button");
    button.type = "button";
    button.className = "thread-row";
    button.setAttribute("aria-current", String(current));
    button.disabled = busy && !current;
    const label = document.createElement("span");
    label.className = "thread-title";
    label.textContent = title;
    const info = document.createElement("span");
    info.className = "thread-meta";
    const name = document.createElement("span");
    name.textContent = profile.name;
    info.append(name);
    const state = (current && runStatus) || (thread.messages.length ? "Done" : "");
    if (state) {
      const badge = document.createElement("span");
      badge.className = "thread-state";
      badge.dataset.state = state;
      badge.textContent = state;
      info.append(badge);
    }
    button.append(label, info);
    button.addEventListener("click", () => {
      showView("chat");
      if (current) {
        element(runStatus === "Needs approval" ? "tool-heading" : busy ? "status" : "message").focus();
      } else {
        changeWorkspace(selectThread(workspace, thread));
      }
    });
    if (current && runStatus === "Needs approval") attention.append(button);
    else list.append(button);
  }
  renderAgentActivity(query);
  document.dispatchEvent(new Event("openkait-activity"));

}

function renderAgentActivity(query) {
  const list = element("agent-activity");
  list.replaceChildren();
  element("agent-count").textContent = workspace.profiles.length;
  for (const profile of workspace.profiles) {
    const role = profile.instruction.trim().split(/[.!?\n]/)[0].trim();
    if (query && ![profile.name, role].some((value) => value.toLowerCase().includes(query))) continue;
    const button = document.createElement("button");
    button.type = "button";
    button.className = "thread-row agent-row";
    button.disabled = busy && profile.id !== workspace.active;
    if (profile.id === workspace.active) button.setAttribute("aria-current", "true");
    const name = document.createElement("span");
    name.className = "thread-title";
    name.textContent = profile.name;
    const meta = document.createElement("span");
    meta.className = "thread-meta";
    const detail = document.createElement("span");
    detail.textContent = role;
    meta.append(detail);
    const agentStatus = (profile.id === workspace.active && runStatus) || "Idle";
    const state = document.createElement("span");
    state.className = "thread-state";
    state.dataset.state = agentStatus;
    state.textContent = agentStatus;
    meta.append(state);
    const initials = document.createElement("span");
    initials.className = "agent-initials";
    initials.setAttribute("aria-hidden", "true");
    const words = profile.name.trim().split(/\s+/);
    const letters = words.length > 1
      ? words.slice(0, 2).map((word) => Array.from(word)[0])
      : Array.from(words[0]).slice(0, 2);
    initials.textContent = letters.join("").toLocaleUpperCase();
    const copy = document.createElement("span");
    copy.className = "agent-copy";
    copy.append(name, meta);
    button.append(initials, copy);
    button.addEventListener("click", () => {
      showView("chat");
      if (profile.id !== workspace.active) changeWorkspace(withThreadFor(workspace, profile.id));
    });
    list.append(button);
  }
  element("rail-agents").hidden = !list.childElementCount;
}

async function changeWorkspace(next) {
  setJobContext();
  const previous = workspace;
  workspace = next;
  setBusy(true);
  status("");
  try {
    await save();
    element("message").value = "";
    if (element("agents").open) element("agents").close();
  } catch (error) {
    workspace = previous;
    status(error.message);
  } finally {
    setBusy(false);
    render();
    element("message").focus();
  }
}

element("chat-search").addEventListener("input", () => {
  if (element("chat-search").value.trim()) {
    for (const id of ["rail-agents", "rail-recent"]) element(id).open = true;
  }
  renderThreads();
});
document.addEventListener("keydown", (event) => {
  if (event.key.toLowerCase() !== "k" || !(event.ctrlKey || event.metaKey)
      || activeView === "first-run" || document.querySelector("dialog[open]")) return;
  event.preventDefault();
  element("activity").classList.add("is-open");
  element("show-activity").setAttribute("aria-expanded", "true");
  element("chat-search").focus();
});
element("show-activity").addEventListener("click", () => {
  const opened = element("activity").classList.toggle("is-open");
  element("show-activity").setAttribute("aria-expanded", String(opened));
  if (opened) element("chat-search").focus();
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && element("activity").classList.contains("is-open") && !document.querySelector("dialog[open]")) {
    closeSidebar();
    element("show-activity").focus();
  }
});
element("new-chat").addEventListener("click", () => {
  const thread = newThread(workspace.active);
  element("chat-search").value = "";
  showView("chat");
  changeWorkspace(selectThread({ ...workspace, threads: [thread, ...workspace.threads] }, thread));
});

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
  for (const id of ["edit", "new", "send", "message", "show-agents", "show-model", "show-chat", "new-chat", "chat-agents", "theme-toggle", "skip-first-run", "try-starter", "mobile-settings", "mobile-theme", "add-agent"]) {
    element(id).disabled = value;
  }
  for (const button of element("profiles").querySelectorAll("button")) {
    button.disabled = value;
  }
  renderThreads();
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
    button.addEventListener("click", () => {
      if (profile.id === workspace.active) element("agents").close();
      else changeWorkspace(withThreadFor(workspace, profile.id));
    });
    element("profiles").append(button);
  }
  renderThreads();
  renderMessages(currentThread().messages);
}

function renderMessages(messages) {
  const list = element("messages");
  list.replaceChildren();
  element("welcome").hidden = messages.length > 0;
  element("folder-shortcut").hidden = messages.length === 0;
  for (const message of messages) {
    if (message.receipt) {
      list.append(renderReceipt(message.receipt));
      continue;
    }
    const card = document.createElement("article");
    card.className = message.role;
    const name = document.createElement("strong");
    name.textContent = message.role === "user" ? "You" : active().name;
    card.append(name, document.createTextNode(message.content));
    list.append(card);
  }
  const log = element("chat-log");
  log.scrollTop = log.scrollHeight;
}

function renderReceipt(receipt) {
  const card = document.createElement("article");
  card.className = "tool-receipt";
  const title = document.createElement("h3");
  title.textContent = receipt.copied + (receipt.copied === 1 ? " PDF copied" : " PDFs copied") + " · " + receipt.skipped + " skipped";
  if (receipt.failed) title.textContent += " · " + receipt.failed + " could not be copied";
  const safety = document.createElement("p");
  safety.textContent = "Originals untouched";
  const header = document.createElement("header");
  const actions = document.createElement("div");
  actions.className = "receipt-actions";
  const routine = document.createElement("button");
  routine.type = "button";
  routine.textContent = "Set up a daily routine";
  routine.addEventListener("click", async () => {
    await openJobs("pdfs");
    element("job-cadence").querySelector('[data-cadence="daily"]').focus();
  });
  actions.append(routine);
  header.append(title, actions);
  card.append(header, safety);
  if (receipt.files.length) {
    const files = document.createElement("ul");
    files.className = "receipt-files";
    for (const file of receipt.files) {
      const entry = document.createElement("li");
      entry.textContent = file;
      files.append(entry);
    }
    card.append(files);
  }
  if (receipt.can_undo && receipt.output_id) card.append(undoControls(receipt.output_id, actions));
  card.append(ruleEditor("agents", active().id));
  if (canPickFolders && receipt.output_id) {
    const open = document.createElement("button");
    open.type = "button";
    open.textContent = "Open folder";
    open.addEventListener("click", () => {
      window.ipc.postMessage(JSON.stringify({
        command: "open_receipt_folder", token, id: receipt.output_id,
      }));
    });
    actions.append(open);
  }
  return card;
}

function ruleEditor(scope, id, existing, onSave) {
  const form = document.createElement("form");
  form.className = "next-rule";
  const label = document.createElement("label");
  label.textContent = "Fix once for next time";
  const input = document.createElement("input");
  input.maxLength = 240;
  input.placeholder = "What should happen next time?";
  input.value = existing || "";
  label.append(input);
  const feedback = document.createElement("p");
  feedback.setAttribute("role", "status");
  const button = document.createElement("button");
  button.type = "submit";
  button.textContent = "Save rule";
  const chip = document.createElement("button");
  chip.type = "button";
  chip.className = "rule-chip";
  function showSaved(rule) {
    chip.hidden = !rule;
    chip.textContent = rule ? rule + " ×" : "";
    chip.setAttribute("aria-label", "Remove saved rule: " + rule);
  }
  showSaved(existing || "");
  chip.addEventListener("click", () => {
    input.value = "";
    form.requestSubmit();
  });
  const saved = document.createElement("div");
  saved.className = "saved-rule";
  saved.append(chip);
  form.append(label, button, feedback, saved);
  const path = "/api/" + scope + "/" + encodeURIComponent(id) + "/rule";
  input.addEventListener("input", () => { input.dataset.edited = "true"; });
  if (scope === "agents") {
    api(path).then((response) => response.json()).then(({rule}) => {
      if (!input.dataset.edited) input.value = rule;
      showSaved(rule);
    }).catch((error) => { feedback.textContent = error.message; });
  }
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    button.disabled = true;
    try {
      const response = await api(path, "PUT", {rule: input.value});
      const {rule} = await response.json();
      input.value = rule;
      showSaved(rule);
      feedback.textContent = rule ? "Rule saved." : "Rule removed.";
      onSave?.(rule);
    } catch (error) {
      feedback.textContent = error.message;
    } finally {
      button.disabled = false;
    }
  });
  return form;
}

function undoControls(id, actions, onUndone) {
  const feedback = document.createElement("p");
  feedback.setAttribute("role", "status");
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "Undo copies";
  button.disabled = true;
  actions.append(button);
  const path = "/api/receipts/" + encodeURIComponent(id) + "/undo";
  function update({attempted, removed, retained}) {
    button.disabled = attempted;
    if (attempted) {
      button.hidden = true;
      const state = document.createElement("strong");
      state.textContent = retained ? "Undo incomplete. " : "Undone. ";
      feedback.replaceChildren(state, document.createTextNode(
        removed + " " + (removed === 1 ? "copy cleared." : "copies cleared.")
        + (retained ? " " + retained + " changed or inaccessible copies kept." : "")
        + " Originals untouched."
      ));
      onUndone?.();
    }
  }
  api(path).then((response) => response.json()).then(update)
    .catch((error) => { feedback.textContent = error.message; });
  button.addEventListener("click", async () => {
    button.disabled = true;
    try {
      const response = await api(path, "POST");
      update(await response.json());
    } catch (error) {
      feedback.textContent = error.message;
      button.disabled = false;
    }
  });
  return feedback;
}

function previewChanges(plan, showPaths = false) {
  const preview = document.createElement("section");
  preview.className = "copy-preview";
  const meta = document.createElement("p");
  meta.textContent = showPaths ? "Selected folders · originals stay in place" : "Sample files · originals stay in place";
  if (showPaths) meta.title = [plan.source, plan.output].join(" → ");
  const columns = document.createElement("div");
  columns.className = "ba-grid";
  const before = document.createElement("div");
  const after = document.createElement("div");
  const heading = (copy) => {
    const text = document.createElement("strong");
    text.textContent = copy;
    return text;
  };
  before.append(heading("Before · " + folderName(plan.source)));
  after.append(heading("After · " + folderName(plan.output)));
  const list = (side, changes, destination) => {
    const items = document.createElement("ul");
    for (const change of changes) {
      const item = document.createElement("li");
      item.textContent = destination ? change.after + (change.skip ? " (existing copy kept)" : "") : change.before;
      items.append(item);
    }
    side.append(items);
  };
  list(before, plan.changes.slice(0, 2), false);
  list(after, plan.changes.slice(0, 2), true);
  const arrow = document.createElement("span");
  arrow.className = "ba-arrow";
  arrow.textContent = "→";
  arrow.setAttribute("aria-hidden", "true");
  columns.append(before, arrow, after);
  preview.append(meta);
  if (plan.changes.length) preview.append(columns);
  else preview.append("No PDFs found.");
  if (plan.changes.length > 2) {
    const rest = document.createElement("details");
    const summary = document.createElement("summary");
    summary.textContent = (plan.changes.length - 2) + " more " + (plan.changes.length === 3 ? "file" : "files");
    rest.append(summary);
    list(rest, plan.changes.slice(2).map((change) => ({
      ...change, after: change.before + " → " + change.after,
    })), true);
    preview.append(rest);
  }
  return preview;
}

function folderName(path) {
  return path.split(/[\\/]/).filter(Boolean).at(-1) || path;
}

function setJobContext(job, title) {
  jobContext = job;
  const context = element("chat-job-context");
  context.hidden = !job;
  context.textContent = job ? "Job: " + title + " · saved job rule applies to this message" : "";
}

window.addEventListener("openkait-receipt-folder", (event) => {
  if (!event.detail) status("The archive folder could not be opened. It may have moved.");
});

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
element("add-agent").addEventListener("click", () => {
  closeSidebar();
  openEditor();
});
element("chat-agents").addEventListener("click", () => element("agents").showModal());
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
element("mobile-settings").addEventListener("click", showModel);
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

    profiles: editing
      ? workspace.profiles.map((item) => item.id === profile.id ? profile : item)
      : [...workspace.profiles, profile],
  };
  workspace = withThreadFor(workspace, profile.id);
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
        if (event.report || event.receipt) onReceipt(event.report, event.receipt, event.output_id);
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
  const thread = currentThread();
  const messages = [...thread.messages, { role: "user", content }];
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
  const onReceipt = (report, message, output_id) => {
    hasToolReceipt = true;
    const receipt = report ? {
      copied: report.copied, skipped: report.skipped, failed: report.failed,
      files: report.examples, output_id, can_undo: report.can_undo,
    } : undefined;
    messages.push({
      role: "assistant", content: report ? summarizeFolders(report) : message,
      local_only: true, receipt,
    });
    renderMessages(messages);
  };
  runStatus = "Running";
  runTitle = thread.messages.length ? titleFor(thread) : content.replace(/\s+/g, " ");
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
      profile_id: profile.id,
      job_id: jobContext,
      messages,
    });
    setJobContext();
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
    renderMessages(thread.messages);
    status(error.message);
  } finally {
    runStatus = "";
    runTitle = "";
    setBusy(false);
    input.focus();
  }

  async function persistChat() {
    thread.messages = messages;
    workspace.threads = [thread, ...workspace.threads.filter((item) => item !== thread)];
    input.value = "";
    await save();
  }
});

const chatLog = element("chat-log");
new ResizeObserver(() => {
  if (!element("tool-approval").hidden) chatLog.scrollTop = chatLog.scrollHeight;
}).observe(chatLog);

let approveTool;
let toolPreview;
function confirmTool() {
  element("tool-rule").replaceChildren(ruleEditor("agents", active().id));
  element("approve-sample").hidden = true;
  element("tool-preview").replaceChildren();
  toolPreview = undefined;
  runStatus = "Needs approval";
  renderThreads();
  element("tool-approval").hidden = false;
  if (canPickFolders && !folderBusy) refreshFolders();
  const log = element("chat-log");
  log.scrollTop = log.scrollHeight;
  element("tool-heading").focus();
  return new Promise((resolve) => { approveTool = resolve; });
}

function answerTool(decision) {
  const resolve = approveTool;
  if (!resolve) return;
  approveTool = undefined;
  toolPreview = undefined;
  element("tool-approval").hidden = true;
  runStatus = "Running";
  renderThreads();
  resolve(decision);
}

element("review-tool").addEventListener("click", async () => {
  try {
    const response = await api("/api/folders/preview?sample=true");
    const {plan} = await response.json();
    if (!approveTool || element("tool-approval").hidden) return;
    toolPreview = {plan, sample: true};
    renderInbox();
    element("tool-preview").replaceChildren(previewChanges(plan));
    element("approve-tool").hidden = true;
    element("approve-sample").hidden = false;
    element("approve-sample").focus();
  } catch (error) {
    element("tool-feedback").textContent = error.message;
  }
});
element("approve-sample").addEventListener("click", () => answerTool({ action: "sample" }));
element("approve-tool").addEventListener("click", () => {
  if (folderPlan) answerTool({ action: "organize", paths: folderPaths, revision: folderPlan.revision });
});
element("decline-tool").addEventListener("click", () => answerTool({ action: "decline" }));

async function initialize() {
  setBusy(true);
  try {
    const response = await api("/api/workspace");
    const saved = await response.json();
    workspace = upgradeChats(saved || { revision: 0, active: defaultProfile.id, profiles: [defaultProfile] });
    if (!saved) {
      const hasRun = await api("/api/jobs").then((response) => response.json())
        .then(({ runs }) => runs.length > 0).catch(() => false);
      if (!hasRun) showView("first-run");
    }
    applyTheme(workspace.theme === "dark");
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
let folderPlan;
const canPickFolders = typeof window.ipc?.postMessage === "function";
let folderBusy = false;
function setFolderBusy(value) {
  folderBusy = value;
  element("folder-sample").disabled = value;
  element("folder-run").disabled = value || !folderPlan?.plan.changes.length;
  element("approve-tool").disabled = value || !folderPlan?.plan.changes.length;
  for (const button of document.querySelectorAll("[data-pick]")) {
    button.disabled = value;
  }
}

function folderStatus(message) {
  element("folder-status").textContent = message;
}

async function refreshFolders() {
  setFolderBusy(true);
  folderPlan = undefined;
  if (!element("tool-approval").hidden) toolPreview = undefined;
  element("approve-sample").hidden = true;
  element("approve-tool").hidden = !canPickFolders;
  for (const id of ["tool-preview", "folder-preview"]) element(id).replaceChildren();
  try {
    folderPaths = await (await api("/api/folders")).json();
    element("folder-source").textContent = folderPaths.source || "Choose your input folder";
    element("folder-output").textContent = folderPaths.output || "Choose where to save copies";
    for (const slot of ["source", "output"]) {
      const choice = element("tool-" + slot);
      choice.textContent = folderPaths[slot] ? folderPaths[slot].split(/[\\/]/).filter(Boolean).at(-1) : "Choose a folder";
      choice.title = folderPaths[slot] || "";
    }
    if (folderPaths.source && folderPaths.output) {
      folderPlan = await (await api("/api/folders/preview")).json();
      for (const id of ["tool-preview", "folder-preview"]) {
        element(id).replaceChildren(previewChanges(folderPlan.plan, true));
      }
      if (!element("tool-approval").hidden) toolPreview = {plan: folderPlan.plan, sample: false};
    }
    if (jobBoard) renderInbox();
  } catch (error) {
    folderStatus(error.message);
    element("tool-feedback").textContent = error.message;
  } finally {
    setFolderBusy(false);
  }
}

function openFolders() {
  folderStatus("");
  element("folder-result").hidden = true;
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
  element("tool-folders").hidden = false;
  element("approve-tool").hidden = false;
  element("folder-run").hidden = false;
  for (const button of document.querySelectorAll("[data-pick]")) {
    button.addEventListener("click", () => {
      setFolderBusy(true);
      folderStatus("");
      element("tool-feedback").textContent = "";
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
  setFolderBusy(true);
  folderStatus(sample ? "Creating and organizing sample PDFs…" : "Organizing PDFs…");
  element("folder-result").hidden = true;
  try {
    const response = await api(sample ? "/api/folders/sample" : "/api/folders", "POST",
      sample ? undefined : {revision: folderPlan?.revision});
    const report = await response.json();
    folderStatus(summarizeFolders(report));
    element("folder-destination").textContent = report.paths.output;
    listInto("folder-files", report.examples);
    listInto("folder-errors", report.errors);
    const receiptActions = element("folder-receipt");
    receiptActions.replaceChildren();
    if (report.can_undo) receiptActions.append(undoControls(report.output_id, receiptActions));
    element("folder-result").hidden = !(report.copied || report.skipped || report.failed);
  } catch (error) {
    folderStatus(error.message);
  } finally {
    setFolderBusy(false);
  }
}

element("folder-sample").addEventListener("click", () => organize(true));
element("folder-run").addEventListener("click", () => organize(false));


async function finishFirstRun(starter) {
  if (!workspace || busy) return;
  const feedback = element("welcome-feedback");
  setBusy(true);
  feedback.textContent = "";
  try {
    await save();
    if (starter) {
      await openJobs(starter);
      await tryJob(starter);
      element("job-history").scrollIntoView({ block: "nearest" });
    } else {
      showView("chat");
    }
  } catch (error) {
    feedback.textContent = error.message;
  } finally {
    setBusy(false);
    if (activeView === "chat") element("message").focus();
  }
}

element("skip-first-run").addEventListener("click", () => finishFirstRun());
element("try-starter").addEventListener("click", () => {
  finishFirstRun(document.querySelector('input[name="starter"]:checked').value);
});
