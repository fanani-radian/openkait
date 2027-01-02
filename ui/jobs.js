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
let selectedJob = "pdfs";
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
  for (const id of ["job-cadence", "job-toggle", "job-try"]) element(id).disabled = value;
  for (const button of document.querySelectorAll("#job-gallery button, #job-runs button")) button.disabled = value;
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
    }
  } catch (error) {
    if (element("jobs").open) element("job-feedback").textContent = error.message;
  } finally {
    activeJobRequest = false;
  }
}

function renderJobs() {
  if (!jobBoard) return;
  const job = jobBoard.jobs.find(({id}) => id === selectedJob);
  const [name, from, task, output] = templates[selectedJob];
  element("job-title").textContent = name;
  element("job-from").textContent = from;
  element("job-task").textContent = task;
  element("job-output").textContent = output;
  element("job-cadence").value = job.cadence;
  element("job-toggle").textContent = job.enabled ? "Turn off" : "Turn on";
  element("job-next").textContent = job.next_due ? "Next check " + jobDate(job.next_due) : "Run on demand";
  element("job-card").hidden = false;
  for (const button of element("job-gallery").children) {
    button.setAttribute("aria-pressed", String(button.dataset.job === selectedJob));
  }
  const history = element("job-runs");
  history.replaceChildren();
  const rows = jobBoard.runs.filter(({job_id}) => job_id === selectedJob);
  element("job-history").hidden = rows.length === 0;
  for (const run of rows) {
    const row = document.createElement("article");
    row.className = "job-run";
    row.dataset.run = run.id;
    row.append(runState(run), jobText("small", (run.origin === "scheduled" ? "Scheduled" : "Manual") + " · " + jobDate(run.created_at)));
    if (run.result) row.append(jobText("p", run.result));
    if (run.status === "needs_approval") {
      row.append(jobText("p", "Run the sample job and save its result here.", "muted"));
      const approve = jobText("button", "Approve & run", "primary");
      approve.type = "button";
      approve.addEventListener("click", () => updateJobs("/api/job-runs/" + encodeURIComponent(run.id) + "/approve", "POST"));
      row.append(approve);
    }
    history.append(row);
  }
  setJobBusy(jobBusy);
}

function runState(run) {
  const state = runStates[run.status];
  const badge = jobText("span", state, "thread-state");
  badge.dataset.state = state;
  return badge;
}

function renderJobActivity() {
  const pending = jobBoard.runs.filter((run) => run.status === "needs_approval").length;
  const notice = element("jobs-notice");
  notice.hidden = pending === 0;
  notice.textContent = pending;
  element("show-jobs").title = pending ? pending + " jobs need approval" : "";
  const list = element("job-activity");
  list.replaceChildren();
  const runs = jobBoard.runs.slice(0, 5);
  element("sidebar-jobs").hidden = runs.length === 0;
  for (const run of runs) {
    const button = jobText("button", templates[run.job_id][0], "job-activity-row");
    button.type = "button";
    button.append(runState(run));
    button.addEventListener("click", () => openJobs(run.job_id, run.id));
    list.append(button);
  }
}

async function openJobs(job = selectedJob, runId) {
  closeSidebar();
  selectedJob = job;
  const version = ++jobOpenVersion;
  element("job-feedback").textContent = "";
  if (!element("jobs").open) element("jobs").showModal();
  renderJobs();
  await refreshJobs();
  if (runId && version === jobOpenVersion) {
    element("job-runs").querySelector(`[data-run="${CSS.escape(runId)}"]`)?.scrollIntoView({ block: "nearest" });
  }
}

async function updateJobs(path, method, body) {
  if (jobBusy) return;
  setJobBusy(true);
  element("job-feedback").textContent = method === "PUT" ? "Saving…" : "Running sample job…";
  try {
    await api(path, method, body);
    element("job-feedback").textContent = "";
  } catch (error) {
    element("job-feedback").textContent = error.message;
  } finally {
    setJobBusy(false);
    await refreshJobs(true);
  }
}

for (const [id, [name]] of Object.entries(templates)) {
  const button = jobText("button", name);
  button.type = "button";
  button.dataset.job = id;
  button.append(jobText("small", "Sample data"));
  button.addEventListener("click", () => openJobs(id));
  element("job-gallery").append(button);
}
element("show-jobs").addEventListener("click", () => openJobs());
element("job-try").addEventListener("click", () => updateJobs("/api/jobs/" + selectedJob + "/try", "POST", { id: crypto.randomUUID() }));
function configureJob(enabled) {
  updateJobs("/api/jobs/" + selectedJob, "PUT", { cadence: element("job-cadence").value, enabled });
}
element("job-toggle").addEventListener("click", () => configureJob(!jobBoard.jobs.find(({id}) => id === selectedJob).enabled));
element("job-cadence").addEventListener("change", () => configureJob(jobBoard.jobs.find(({id}) => id === selectedJob).enabled));
refreshJobs();
setInterval(() => refreshJobs(), 3000);
