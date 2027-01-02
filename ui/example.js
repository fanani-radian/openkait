"use strict";

// Show an Example: a file plus a plain-English result becomes an editable work card.
const exampleStarters = {
  orders: {
    file_name: "sample-orders.csv",
    content: "Date,Customer,Region,Amount\n2026-12-28,Harbor Cafe,North,1250.00\n2026-12-28,Lumen Studio,South,840.50\n2026-12-29,Oak & Pine,North,310.00\n2026-12-29,Harbor Cafe,North,95.00\n2026-12-30,Tidewater Inn,West,2100.00\n2026-12-30,Lumen Studio,South,460.00\n",
    wanted: "Total Amount by Region, every weekday morning",
  },
  notes: {
    file_name: "sample-team-notes.txt",
    content: "Monday catch-up\n- [x] Book the delivery van\n- [ ] Send Harbor Cafe the new price list\nMaya needs to confirm stock for Tidewater Inn\nThe new shelves look great\nTo do: update the holiday hours\n",
    wanted: "List the open to-dos, weekly",
  },
};
const exampleFields = { name: "name", task: "task", format: "format", cadence: "when" };
let exampleId = crypto.randomUUID();
let exampleFile;
let exampleTried = false;
let exampleBusy = false;

function exampleFeedback(message, kind = "") {
  element("example-feedback").textContent = message;
  element("example-feedback").dataset.kind = kind;
}

function setExampleBusy(value) {
  exampleBusy = value;
  for (const control of document.querySelectorAll("#view-example :is(button, input, select, textarea)")) control.disabled = value;
  if (!value) updateExampleActions();
}

function updateExampleActions() {
  const manual = element("example-when").value === "manual";
  element("example-on").hidden = manual;
  element("example-on").disabled = !exampleTried;
  element("example-open").hidden = !exampleTried;
  // One main action at a time: make the card, try it, then turn it on.
  element("example-draft").classList.toggle("primary", element("example-card").hidden);
  element("example-try").classList.toggle("primary", !exampleTried);
  element("example-on").classList.toggle("primary", exampleTried);
  element("example-draft").disabled = !exampleFile?.content;
  element("example-next").textContent = !exampleTried ? "Try the sample first. Nothing is scheduled yet."
    : manual ? "Saved in Jobs. Run it whenever you like."
    : "Turn on to get an approval request on this schedule. Each run still needs your OK.";
}

function exampleChanged() {
  exampleTried = false;
  element("example-receipt").hidden = true;
  exampleFeedback("");
  updateExampleActions();
}

function showExampleFile(file) {
  exampleFile = file;
  element("example-file-name").textContent = file.file_name;
  element("example-from").textContent = file.file_name;
  element("example-preview").hidden = !file.content;
  element("example-preview").textContent = (file.content || "").slice(0, 4000).split("\n").slice(0, 8).join("\n");
  exampleChanged();
}

async function readExampleFile(file) {
  if (file.size > 200000) throw new Error("Choose a smaller example, up to 200 KB.");
  if (!/\.(csv|tsv|txt|md)$/i.test(file.name)) throw new Error("Choose a CSV table or a plain text file (.csv, .tsv, .txt, .md).");
  return { file_name: file.name, content: await file.text() };
}

async function takeExampleFile(file) {
  if (!file || exampleBusy) return;
  try {
    showExampleFile(await readExampleFile(file));
  } catch (error) {
    exampleFeedback(error.message, "error");
  }
}

function fillExampleCard(card) {
  for (const [key, id] of Object.entries(exampleFields)) element("example-" + id).value = card[key];
  element("example-card").hidden = false;
}

function resetExample() {
  exampleId = crypto.randomUUID();
  exampleFile = undefined;
  element("example-file-name").textContent = "Drop a file here, or choose one";
  element("example-preview").hidden = true;
  element("example-wanted").value = "";
  element("example-form").hidden = false;
  element("example-card").hidden = true;
  element("example-title").textContent = "Show an example";
  exampleChanged();
}

async function withExampleBusy(message, work) {
  if (exampleBusy) return;
  setExampleBusy(true);
  exampleFeedback(message, "running");
  try {
    await work();
  } catch (error) {
    exampleFeedback(error.message, "error");
  } finally {
    setExampleBusy(false);
  }
}

function draftExample() {
  return withExampleBusy("Making a work card…", async () => {
    const response = await api("/api/examples/draft", "POST", { ...exampleFile, wanted: element("example-wanted").value });
    exampleChanged();
    fillExampleCard(await response.json());
    element("example-card-title").focus();
  });
}

function tryExample() {
  return withExampleBusy("Running on the copy of your example…", async () => {
    const run = crypto.randomUUID();
    const card = Object.fromEntries(Object.entries(exampleFields).map(([key, id]) => [key, element("example-" + id).value]));
    exampleTried = false;
    element("example-receipt").hidden = true;
    // A card opened from Jobs already has its file saved, so there is no content to send again.
    await api("/api/examples/" + exampleId, "PUT", { ...card, file: exampleFile.content ? exampleFile : null });
    await api("/api/jobs/" + exampleId + "/try", "POST", { id: run });
    const board = await (await api("/api/jobs")).json();
    const result = board.runs.find(({ id }) => id === run);
    exampleTried = result?.status === "done";
    if (!exampleTried) throw new Error(result?.result || "Could not find the sample result. Try again.");
    element("example-result").textContent = result.result;
    element("example-receipt").hidden = false;
    exampleFeedback("");
    refreshJobs(true);
    element("example-receipt").scrollIntoView({ block: "nearest" });
  });
}

function turnOnExample() {
  return withExampleBusy("Turning on…", async () => {
    await api("/api/jobs/" + exampleId, "PUT", { cadence: element("example-when").value, enabled: true });
    exampleFeedback("");
    await refreshJobs(true);
    openJobs(exampleId);
  });
}

function editExample(job) {
  resetExample();
  exampleId = job.id;
  showExampleFile({ file_name: job.card.file_name });
  fillExampleCard({ ...job.card, cadence: job.cadence });
  element("example-form").hidden = true;
  element("example-title").textContent = "Edit work card";
  if (job.enabled) exampleFeedback("This routine is on. Trying an edited card turns it off until you turn it on again.");
  showView("example");
}

async function deleteExample(job) {
  if (!window.confirm("Delete “" + job.card.name + "”, its run history, and OpenKAIT’s copy of the example? Your original file stays.")) return;
  try {
    await api("/api/examples/" + job.id, "DELETE");
    openJobs();
    await refreshJobs(true);
  } catch (error) {
    showJobFeedback(error.message, "error");
  }
}

// Used by approval cards in jobs.js. This only replaces the copy. The run still waits for approval.
async function useNewerFile(id, file) {
  if (!file) return;
  try {
    await api("/api/examples/" + id + "/file", "PUT", await readExampleFile(file));
    await refreshJobs(true);
    showJobFeedback("Ready to run on " + file.name + ". Approve when you’re ready.");
  } catch (error) {
    showJobFeedback(error.message, "error");
  }
}

function newerFileAction(id) {
  const picker = document.createElement("input");
  picker.type = "file";
  picker.accept = ".csv,.tsv,.txt,.md";
  picker.addEventListener("change", () => useNewerFile(id, picker.files[0]));
  return statusAction("Use a newer file", () => picker.click());
}

for (const button of document.querySelectorAll("[data-example-pick]")) {
  button.addEventListener("click", () => element("example-file").click());
}
element("example-file").addEventListener("change", async () => {
  await takeExampleFile(element("example-file").files[0]);
  element("example-file").value = "";
});
const exampleDrop = element("example-drop");
// Without this, dropping a file beside the box would replace the app with the file.
for (const type of ["dragover", "drop"]) document.addEventListener(type, (event) => event.preventDefault());
exampleDrop.addEventListener("dragover", () => exampleDrop.classList.add("is-over"));
exampleDrop.addEventListener("dragleave", () => exampleDrop.classList.remove("is-over"));
exampleDrop.addEventListener("drop", (event) => {
  exampleDrop.classList.remove("is-over");
  takeExampleFile(event.dataTransfer.files[0]);
});
for (const button of document.querySelectorAll("[data-example-starter]")) {
  button.addEventListener("click", () => {
    const { wanted, ...file } = exampleStarters[button.dataset.exampleStarter];
    element("example-wanted").value = wanted;
    element("example-card").hidden = true;
    exampleId = crypto.randomUUID();
    showExampleFile(file);
  });
}
for (const button of document.querySelectorAll("[data-new-example]")) button.addEventListener("click", resetExample);
element("example-form").addEventListener("submit", (event) => {
  event.preventDefault();
  draftExample();
});
element("example-card").addEventListener("submit", (event) => {
  event.preventDefault();
  tryExample();
});
element("example-card").addEventListener("input", (event) => {
  if (event.target.id !== "example-when") return exampleChanged();
  if (!exampleTried) return updateExampleActions();
  withExampleBusy("Saving…", async () => {
    await api("/api/jobs/" + exampleId, "PUT", { cadence: event.target.value, enabled: false });
    exampleFeedback("");
  });
});
element("example-on").addEventListener("click", turnOnExample);
element("example-open").addEventListener("click", () => openJobs(exampleId));
updateExampleActions();

// Keeps "08:00" on this computer's clock, including after travel or a daylight-saving change.
let sentOffset;
async function syncClock() {
  const utc_offset = -new Date().getTimezoneOffset();
  if (utc_offset === sentOffset) return;
  try {
    await api("/api/clock", "PUT", { utc_offset });
    sentOffset = utc_offset;
  } catch {
    // The next check tries again.
  }
}
syncClock();
setInterval(syncClock, 30000);
