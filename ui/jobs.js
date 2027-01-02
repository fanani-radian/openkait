"use strict";

const templates = {
  pdfs: ["Organize PDFs", "Three sample PDF files", "Copy PDFs into monthly folders", "Local sample archive"],
  sales: ["Admin Sales", "Sample customer inquiry", "Summarize the inquiry and draft a reply", "Draft in run history"],
  summary: ["Daily Summary", "Sample team updates", "Summarize open items and next steps", "Summary in run history"],
};
const runStates = {
  needs_approval: "Needs approval",
  running: "Running",
  done: "Done",
  failed: "Failed",
};
let selectedJob = "";
let jobBoard;
let boardVersion = "";
let jobBusy = false;
let activeJobRequest = false;
let jobOpenVersion = 0;

function jobText(tag, content, className) {
  const node = document.createElement(tag);
  node.textContent = content;
  if (className) node.className = className;
  return node;
}

function jobDate(seconds) {
  return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(seconds * 1000);
}

function setJobBusy(value) {
  jobBusy = value;
  const job = jobBoard?.jobs.find(({id}) => id === selectedJob);
  element("job-toggle").disabled = value || !job || job.cadence === "manual";
  element("job-try").disabled = value || !job;
  for (const button of document.querySelectorAll("#job-gallery button, #job-runs button, #job-cadence button, #inbox-approvals button, #routine-list button, #inbox-results button")) button.disabled = value;
}

async function refreshJobs(force = false) {
  if (activeJobRequest) return;
  activeJobRequest = true;
  try {
    const response = await api("/api/jobs");
    const version = await response.text();
    if (force || version !== boardVersion) {
      boardVersion = version;
      jobBoard = JSON.parse(version);
      renderJobs();
      renderJobActivity();
      renderInbox();
      renderRoutines();
      setJobBusy(jobBusy);
    }
  } catch (error) {
    showJobFeedback(error.message, "error");
    if (!jobBoard) element("inbox-intro").textContent = "Could not load the inbox. Open Jobs to try again.";
  } finally {
    activeJobRequest = false;
  }
}

function renderJobs() {
  if (!jobBoard) return;
  renderGallery();
  element("job-card").hidden = !selectedJob;
  element("job-history").hidden = true;
  if (!selectedJob) {
    setJobBusy(jobBusy);
    return;
  }
  const job = jobBoard.jobs.find(({id}) => id === selectedJob);
  const [name, from, task, output] = templates[selectedJob];
  element("job-title").textContent = name;
  element("job-from").textContent = from;
  element("job-task").textContent = task;
  element("job-output").textContent = output;
  for (const button of element("job-cadence").children) {
    button.setAttribute("aria-pressed", String(button.dataset.cadence === job.cadence));
  }
  element("job-toggle").textContent = job.enabled ? "Turn off" : "Turn on";
  element("job-next").textContent = job.next_due ? "Next check " + jobDate(job.next_due) : job.cadence === "manual" ? "Choose Daily or Weekly to turn on a routine" : "Routine is off";
  element("job-card").hidden = false;
  for (const button of element("job-gallery").children) {
    button.setAttribute("aria-pressed", String(button.dataset.job === selectedJob));
  }
  const history = element("job-runs");
  history.replaceChildren();
  const rows = jobBoard.runs.filter(({job_id}) => job_id === selectedJob);
  element("job-history").hidden = rows.length === 0;
  for (const run of rows) history.append(renderRun(run));
  setJobBusy(jobBusy);
}

function runState(run) {
  const state = runStates[run.status];
  const badge = jobText("span", state, "thread-state");
  badge.dataset.state = state;
  return badge;
}

function statusAction(label, action, primary = false) {
  const button = jobText("button", label, primary ? "primary" : undefined);
  button.type = "button";
  button.addEventListener("click", action);
  return button;
}

function renderRun(run, label = false) {
  const row = document.createElement("article");
  row.className = "job-run";
  row.dataset.run = run.id;
  row.dataset.status = run.status;
  const title = templates[run.job_id][0];
  if (label) row.append(jobText("h3", title));
  row.append(runState(run), jobText("small", (run.origin === "scheduled" ? "Scheduled" : "Manual") + " · " + jobDate(run.created_at)));
  if (run.result) {
    const [summary, location] = run.result.split("\nSaved to ");
    row.append(jobText("p", summary));
    if (location) {
      const detail = document.createElement("details");
      detail.append(jobText("summary", "Archive location"), jobText("p", location, "muted"));
      row.append(detail);
    }
  }
  if (run.status === "needs_approval") {
    row.append(jobText("p", templates[run.job_id][1] + " → " + templates[run.job_id][3] + ". No external apps.", "muted"));
    row.append(statusAction("Approve & run", () => approveJob(run), true));
  }
  if (run.status === "failed") row.append(statusAction("Try again", () => tryJob(run.job_id)));
  return row;
}

function approveJob(run) {
  updateJobs("/api/job-runs/" + encodeURIComponent(run.id) + "/approve", "POST");
}
function tryJob(id) {
  return updateJobs("/api/jobs/" + id + "/try", "POST", { id: crypto.randomUUID() });
}

function renderGallery() {
  const gallery = element("job-gallery");
  gallery.replaceChildren();
  for (const [id, [name, from, task, output]] of Object.entries(templates)) {
    const card = document.createElement("article");
    const job = jobBoard.jobs.find((item) => item.id === id);
    card.className = "template-card";
    card.dataset.selected = String(id === selectedJob);
    const chip = jobText("span", "Sample data", "sample-chip");
    const actions = document.createElement("div");
    actions.className = "actions";
    actions.append(statusAction("Open card", () => openJobs(id)), statusAction("Try once", () => {
      openJobs(id);
      tryJob(id);
    }, true));
    card.append(chip, jobText("h3", name), jobText("p", task, "muted"),
      jobText("p", "From " + from + " · Output " + output, "template-io"),
      jobText("small", job.enabled && job.cadence !== "manual" ? "Routine on · " + job.cadence : "Run on demand", "muted"), actions);
    gallery.append(card);
  }
}

function waitingRows() {
  return jobBoard?.runs.filter((run) => run.status === "needs_approval") ?? [];
}

function renderJobActivity() {
  const waiting = waitingRows();
  const count = waiting.length + Number(runStatus === "Needs approval");
  const notice = element("jobs-notice");
  notice.hidden = count === 0;
  notice.textContent = count;
  const list = element("job-activity");
  const attention = element("attention-list");
  list.replaceChildren();
  for (const entry of attention.querySelectorAll("[data-job-run]")) entry.remove();
  const query = element("chat-search").value.trim().toLowerCase();
  for (const run of jobBoard?.runs ?? []) {
    const name = templates[run.job_id][0];
    const pending = run.status === "needs_approval";
    if (railFilter === "chats" || (railFilter === "waiting" && !pending)) continue;
    if (query && !name.toLowerCase().includes(query)) continue;
    if (!pending && list.childElementCount >= 5) continue;
    const button = statusAction(name, () => openJobs(run.job_id, run.id));
    button.className = "job-activity-row";
    button.dataset.jobRun = run.id;
    button.append(runState(run));
    (pending ? attention : list).append(button);
  }
  element("rail-attention").hidden = attention.childElementCount === 0;
  element("rail-recent").hidden = !list.childElementCount && !element("thread-list").childElementCount;
}

function renderInbox() {
  const waiting = waitingRows();
  const chatWaiting = runStatus === "Needs approval";
  const count = waiting.length + Number(chatWaiting);
  element("inbox-heading").textContent = count ? count + (count === 1 ? " item needs your OK" : " items need your OK") : "All clear";
  element("inbox-intro").textContent = count ? "Review what each job will read and save before approving." : "Nothing is waiting for approval.";
  const approvals = element("inbox-approvals");
  approvals.replaceChildren(...waiting.map((run) => renderRun(run, true)));
  if (chatWaiting) {
    const card = document.createElement("article");
    card.className = "job-run";
    card.dataset.status = "needs_approval";
    card.append(jobText("h3", "Organize PDFs"), jobText("p", "Requested in chat. Review the folders before running.", "muted"),
      statusAction("Review in chat", () => {
        showView("chat");
        element("review-tool").focus();
      }, true));
    approvals.prepend(card);
  }
  const results = jobBoard?.runs.filter((run) => run.status === "done" || run.status === "failed").slice(0, 3) ?? [];
  const latest = element("inbox-results");
  latest.replaceChildren(...results.map((run) => renderRun(run, true)));
  if (!results.length) latest.append(jobText("p", "Results will appear here after you run a job.", "muted"));
}

function renderRoutines() {
  const jobs = jobBoard.jobs;
  const today = new Date();
  today.setHours(0, 0, 0, 0);
  const week = element("routine-week");
  week.replaceChildren();
  for (let offset = 0; offset < 7; offset += 1) {
    const day = new Date(today);
    day.setDate(day.getDate() + offset);
    const end = new Date(day);
    end.setDate(end.getDate() + 1);
    const tile = document.createElement("div");
    tile.append(jobText("strong", offset ? new Intl.DateTimeFormat(undefined, {weekday:"short", day:"numeric"}).format(day) : "Today"));
    for (const job of jobs) {
      if (!job.enabled || !job.next_due) continue;
      const interval = job.cadence === "daily" ? 86400000 : 604800000;
      const next = job.next_due * 1000;
      const occurrence = next + Math.max(0, Math.ceil((day - next) / interval)) * interval;
      if (occurrence < end) tile.append(jobText("small", templates[job.id][0]));
    }
    week.append(tile);
  }
  const list = element("routine-list");
  list.replaceChildren();
  for (const job of jobs) {
    const row = document.createElement("article");
    row.className = "job-run";
    const run = waitingRows().find((item) => item.job_id === job.id);
    row.dataset.status = run ? "needs_approval" : "";
    row.append(jobText("h3", templates[job.id][0]), jobText("p", job.next_due ? "Next check " + jobDate(job.next_due) : "Run on demand", "muted"));
    if (run) row.append(statusAction("Approve & run", () => approveJob(run), true));
    row.append(statusAction("Open work card", () => openJobs(job.id)));
    if (job.cadence !== "manual") row.append(statusAction(job.enabled ? "Turn off" : "Turn on", () => configureJob(job.id, job.cadence, !job.enabled)));
    list.append(row);
  }
}

async function openJobs(job = "", runId) {
  selectedJob = job;
  const version = ++jobOpenVersion;
  showView("jobs");
  showJobFeedback("");
  renderJobs();
  await refreshJobs();
  if (job && version === jobOpenVersion) {
    const target = runId ? element("job-runs").querySelector(`[data-run="${CSS.escape(runId)}"]`) : element("job-card");
    target?.scrollIntoView({ block: "nearest" });
  }
}

function showJobFeedback(message, kind = "") {
  for (const id of ["job-feedback", "inbox-feedback", "routine-feedback"]) {
    element(id).textContent = message;
    element(id).dataset.kind = kind;
  }
}

async function updateJobs(path, method, body) {
  if (jobBusy) return;
  setJobBusy(true);
  showJobFeedback(method === "PUT" ? "Saving…" : "Running sample job…", "running");
  try {
    await api(path, method, body);
    showJobFeedback("");
  } catch (error) {
    showJobFeedback(error.message, "error");
  } finally {
    setJobBusy(false);
    await refreshJobs(true);
  }
}

function configureJob(id, cadence, enabled) {
  updateJobs("/api/jobs/" + id, "PUT", { cadence, enabled });
}

element("show-jobs").addEventListener("click", () => openJobs());
for (const button of document.querySelectorAll("[data-job-open]")) {
  button.addEventListener("click", () => openJobs(button.dataset.jobOpen));
}
element("job-try").addEventListener("click", () => tryJob(selectedJob));
element("job-toggle").addEventListener("click", () => {
  const job = jobBoard.jobs.find(({id}) => id === selectedJob);
  configureJob(job.id, job.cadence, !job.enabled);
});
for (const button of element("job-cadence").children) {
  button.addEventListener("click", () => {
    const job = jobBoard.jobs.find(({id}) => id === selectedJob);
    configureJob(job.id, button.dataset.cadence, button.dataset.cadence === "manual" ? false : job.enabled);
  });
}
document.addEventListener("openkait-activity", () => {
  renderJobActivity();
  if (jobBoard) renderInbox();
  setJobBusy(jobBusy);
});
refreshJobs();
setInterval(() => refreshJobs(), 3000);


function updateStarterPreview() {
  const id = document.querySelector('input[name="starter"]:checked').value;
  const [, from, task, output] = templates[id];
  element("starter-from").textContent = from;
  element("starter-task").textContent = task;
  element("starter-output").textContent = output;
}
element("first-run-starters").addEventListener("change", updateStarterPreview);
updateStarterPreview();
