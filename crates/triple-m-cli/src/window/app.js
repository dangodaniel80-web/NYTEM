"use strict";
// Everything shown here is put in as plain text, never as HTML: file contents and the AI's words
// are not to be trusted.
const $ = (id) => document.getElementById(id);
const STORE = "triple-m-key";
const VERDICTS = {
  proven_fixed: ["Proven fixed", "good"],
  still_working: ["Still working", "good"],
  still_failing: ["Still failing", "unsure"],
  broke: ["It broke something", "bad"],
  not_proven: ["Not proven", "unsure"],
};
let key = "";
let last = {};
let choosing = false;
let shownReceipt = "";
let shownQuestion = 0;
let shownLine = 0;
let gone = false;
let lookOnly = false;

function make(tag, text, className) {
  const el = document.createElement(tag);
  el.textContent = text;
  if (className) el.className = className;
  return el;
}

function alertUser(text) {
  $("alert").textContent = text || "";
  $("alert").hidden = !text;
}

async function call(path, body) {
  const options = { headers: { "X-Triple-M-Key": key } };
  if (body !== undefined) {
    options.method = "POST";
    options.headers["Content-Type"] = "application/json";
    options.body = JSON.stringify(body);
  }
  let response;
  try {
    response = await fetch(path, options);
  } catch {
    gone = true;
    throw new Error("Triple M has stopped. Open it again from its icon to go on.");
  }
  const data = await response.json().catch(() => ({}));
  if (response.status === 401) gone = true;
  if (!response.ok) throw new Error(data.error || "That did not work. Try again.");
  return data;
}

// Runs one action from a button, then shows the new state.
async function act(work) {
  alertUser("");
  try {
    await work();
    await refresh();
  } catch (error) {
    alertUser(error.message);
  }
}

function measured(result) {
  if (!result) return "not run";
  const words = { passed: "passed", failed: "failed", timed_out: "took too long", no_tests: "nothing wrong" };
  const word = words[result.state] || "no answer";
  const total = (result.passed || 0) + (result.failed || 0);
  return total ? `${word}\n${result.passed} of ${total} tests` : word;
}

function files(list) {
  const more = list.length - 5;
  return list.slice(0, 5).join("\n") + (more > 0 ? `\nand ${more} more` : "");
}

function drawReceipt(receipt, running) {
  const box = $("receipt");
  box.hidden = !receipt;
  if (!receipt) {
    shownReceipt = "";
    return;
  }
  const [title, tone] = VERDICTS[receipt.verdict];
  const isNew = shownReceipt !== receipt.snapshot;
  shownReceipt = receipt.snapshot;
  box.className = tone + (isNew ? " new" : box.classList.contains("new") ? " new" : "");
  $("verdict").textContent = receipt.undone && !receipt.put_back ? "Undone" : title;
  // The heading already says the first few words.
  const heading = `${title}. `;
  const words = receipt.summary.startsWith(heading)
    ? receipt.summary.slice(heading.length)
    : receipt.summary;
  if (receipt.put_back && !receipt.undone) {
    $("summary").textContent = "You are using the changed version. The check failed with it.";
  } else if (receipt.undone && !receipt.put_back) {
    $("summary").textContent = "This job's changes were undone.";
  } else {
    $("summary").textContent = words;
  }
  const facts = [
    ["Check", receipt.check || "none found"],
    ["Before", measured(receipt.before)],
    ["After", measured(receipt.after)],
  ];
  if (receipt.changed.length) facts.push(["Changed", files(receipt.changed)]);
  if (receipt.created.length) facts.push(["Created", files(receipt.created)]);
  if (receipt.tests_changed.length) facts.push(["Tests changed", files(receipt.tests_changed)]);
  $("facts").replaceChildren(...facts.flatMap(([a, b]) => [make("dt", a), make("dd", b)]));
  if (receipt.not_ours.length) facts.push(["Not by me", files(receipt.not_ours)]);
  const canUndo = receipt.put_back ? "Put my files back" : "Undo these changes";
  const canReturn = receipt.put_back ? "Use the changed version anyway" : "Bring the changes back";
  $("undo").textContent = receipt.undone ? canReturn : canUndo;
  $("undo").disabled = running;
}

function drawLines(lines) {
  const list = $("lines");
  const newest = lines.length ? lines[lines.length - 1].n : 0;
  if (newest === shownLine) return;
  if (newest < shownLine || !lines.length) list.replaceChildren();
  const from = list.childElementCount ? shownLine : 0;
  const atEnd = window.innerHeight + window.scrollY > document.body.scrollHeight - 160;
  for (const line of lines) {
    if (line.n > from) list.append(make("li", line.text, line.kind));
  }
  shownLine = newest;
  if (atEnd) window.scrollTo(0, document.body.scrollHeight);
}

function drawQuestion(question) {
  $("question").hidden = !question;
  if (!question || question.id === shownQuestion) return;
  shownQuestion = question.id;
  $("question-title").textContent = question.title;
  $("question-detail").textContent = question.detail;
  $("question").querySelector("details").open = true;
  // Focus goes to the box, not to Yes: a key pressed while typing must not approve anything.
  $("question").focus();
}

function draw(state) {
  const firstFolder = !choosing && state.ready && !state.project;
  last = state;
  if (firstFolder) {
    choosing = true;
    openFolder(null);
  }
  $("need-key").hidden = state.ready;
  $("need-folder").hidden = !state.ready || !choosing;
  $("work").hidden = !state.ready || choosing;
  $("keep-folder").hidden = !state.project;
  $("folder").hidden = !state.project || choosing;
  $("folder").textContent = state.project ? `Project: ${state.project.split(/[\\/]/).pop()}` : "";
  $("folder").title = state.project || "";
  $("folder").disabled = state.running;
  $("empty").hidden = state.lines.length > 0;
  $("send").disabled = state.running;
  $("send").textContent = state.running ? "Working" : "Start";
  $("stop").hidden = !state.running;
  $("mode").disabled = state.running;
  if (document.activeElement !== $("mode")) $("mode").value = lookOnly ? "look" : state.mode;
  drawLines(state.lines);
  drawQuestion(state.question);
  drawReceipt(state.receipt, state.running);
  $("promise").textContent = state.check
    ? `Before and after each job I run your tests: ${state.check}`
    : "This project has no tests, so I can only check links and data files. You can always undo.";
}

async function refresh() {
  draw(await call("/api/state"));
}

async function openFolder(path) {
  try {
    const found = await call("/api/folders", { path });
    $("where").textContent = found.path;
    const rows = found.folders.map((f) => [f.name, f.path]);
    if (found.parent) rows.unshift(["Go up one folder", found.parent]);
    $("folders").replaceChildren(
      ...rows.map(([name, target]) => {
        const button = make("button", name);
        button.type = "button";
        button.addEventListener("click", () => openFolder(target));
        const item = document.createElement("li");
        item.append(button);
        return item;
      }),
    );
    $("folders").scrollTop = 0;
    $("use-folder").disabled = !found.usable;
    $("folder-note").hidden = found.usable;
    alertUser("");
  } catch (error) {
    alertUser(error.message);
  }
}

$("key-form").addEventListener("submit", (event) => {
  event.preventDefault();
  act(async () => {
    await call("/api/key", { key: $("key").value });
    $("key").value = "";
  });
});
$("goal-form").addEventListener("submit", (event) => {
  event.preventDefault();
  if (last.running) return;
  act(async () => {
    await call("/api/goal", { text: $("goal").value, look: lookOnly });
    $("goal").value = "";
    lookOnly = false;
  });
});
$("goal").addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    $("goal-form").requestSubmit();
  }
});
for (const button of document.querySelectorAll(".ideas button")) {
  button.addEventListener("click", () => {
    $("goal").value = button.textContent;
    lookOnly = "look" in button.dataset;
    $("mode").value = lookOnly ? "look" : last.mode;
    $("goal").focus();
  });
}
for (const button of document.querySelectorAll("[data-answer]")) {
  button.addEventListener("click", () =>
    act(() => call("/api/answer", { id: shownQuestion, answer: button.dataset.answer })),
  );
}
$("stop").addEventListener("click", () => act(() => call("/api/stop", {})));
$("undo").addEventListener("click", () => act(() => call("/api/undo", {})));
$("mode").addEventListener("change", () => {
  const mode = $("mode").value;
  lookOnly = false;
  $("mode").blur();
  act(() => call("/api/mode", { mode }));
});
$("folder").addEventListener("click", () => {
  choosing = true;
  draw(last);
  openFolder(last.project);
});
$("keep-folder").addEventListener("click", () => {
  choosing = false;
  draw(last);
});
$("use-folder").addEventListener("click", () =>
  act(async () => {
    await call("/api/project", { path: $("where").textContent });
    choosing = false;
  }),
);

async function start() {
  const code = location.hash.slice(1);
  // The code works once; take it out of the address bar and the history.
  history.replaceState(null, "", location.pathname);
  try {
    if (code) {
      key = (await call("/api/enter", { code })).key;
      sessionStorage.setItem(STORE, key);
    } else {
      key = sessionStorage.getItem(STORE) || "";
    }
  } catch (error) {
    alertUser(error.message);
    return;
  }
  while (!gone) {
    try {
      await refresh();
    } catch (error) {
      alertUser(error.message);
    }
    await new Promise((done) => setTimeout(done, last.running ? 600 : 2000));
  }
}
start();
