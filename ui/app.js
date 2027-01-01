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
  for (const id of ["edit", "new", "send", "message", "base", "model", "key"]) {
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
  if (messages.length === 0) {
    const empty = document.createElement("p");
    empty.className = "empty";
    empty.textContent = active().id === "sales"
      ? "Paste a sales inquiry to summarize it and draft a follow-up."
      : "Send a message to start a conversation.";
    list.append(empty);
  }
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

element("new").addEventListener("click", () => openEditor());
element("edit").addEventListener("click", () => openEditor(active()));
element("cancel").addEventListener("click", () => element("editor").close());
element("profile-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const name = element("name").value.trim();
  const instruction = element("instruction").value.trim();
  if (!name || !instruction) return;
  const previous = workspace;
  const profile = { id: crypto.randomUUID(), messages: [], ...editing, name, instruction };
  workspace = {
    revision: previous.revision,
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
    element("provider").open = true;
    (base ? element("model") : element("base")).focus();
    status("Set a base URL and model to start chatting.");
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
    setBusy(false);
    render();
  } catch (error) {
    status(error.message);
  }
}
initialize();
