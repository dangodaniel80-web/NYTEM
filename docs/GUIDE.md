# Guide

The details of every command. To get started, read the [README](../README.md). `nytem COMMAND --help` explains one command.

## The chat screen

Run `nytem` with no command (or `nytem chat --root path/to/project`) to open a coloured, interactive screen. Type a goal in plain words and watch the agent work, step by step. The agent is the same one as the `do` command, with the same limits and the same snapshot before the first change.

- You can just talk to it. Greetings, questions and chat get a direct answer in a few words, and it remembers the last few messages. When you ask for a job, it does the work with its tools. `/model` tells you which provider is answering and that your code goes there. The screen says when another model makes the plan or takes over.
- It starts in **autonomous** mode: it changes things without asking, and takes a snapshot first. `/ask` makes it show each change and wait for one key: `y` yes, `n` no, `a` yes to all from now on. `/read` makes it look only. `/auto` goes back to autonomous. Set `NYTEM_MODE=ask` (or `read`) in `.env` to start in another mode.
- **Jobs:** `/fix` finds what is broken, fixes it and proves it (`/fix src/` looks only there). `/check` does the same but only reports. `/test` runs your project's tests without the AI. `/review` reviews your own uncommitted change.
- **Undo:** `/changes` shows what the last job changed, line by line. `/undo` puts those files back and `/redo` brings the agent's version back. This still works after you close Nytem. `/snapshots` and `/restore ID` go back to an older copy of the whole project.
- **Other:** `/model` lets you pick a service and then one of its models with the arrow keys, `/new` forgets the conversation, `/status`, `/steps N`, `/help`, `/quit`. Ctrl+C stops a job, also while the model is thinking.
- The older names `/charge`, `/look` and `/fallback` still work.
- `/color lavender|coral|cyan|blue|violet|green|amber` changes the accent colour. Set `NYTEM_COLOR` in `.env` to keep one. Set `NO_COLOR=1` for no colour.
- Each job is a separate run. It gets the last few messages, not what the job before it read.
- Without a keyboard (for example when piped), changes are refused unless the mode is autonomous.

## Prove the work of any AI tool

`nytem prove` writes a receipt for work that Nytem did not do: by Claude Code, Codex, Cursor, Antigravity, another tool or you. It needs no key, uses no AI and sends nothing out.

```bash
nytem prove run -- claude   # tests, starts claude, tests again when you leave it
nytem prove start           # or by hand: before the work
nytem prove finish          # and after it
```

- **What is run:** `checks.toml` when there is one, else the usual tests, the same as `nytem test`. After the work, the check from *before* the work is run, so a tool cannot swap it for an easier one. If the check or old tests were changed, the work is not called proven.
- **Nothing is put back without your yes.** When something broke, it asks. In a script, `--put-back` answers yes. Later, `nytem undo` does the same and `nytem redo` brings the work back.
- **Your own edits count too.** Nytem cannot tell who changed a file, so everything that changed since the start is in the receipt and is put back together. A file you change after the receipt is left alone.
- **Broken work cannot be hidden by starting again.** When files changed and the work was not measured, or broke something, `start` says no. Finish it, undo it, or say `nytem prove start --again` yourself.
- **After a fix, run `finish` again.** It compares with the same start.
- Exit code 0 means proven fixed or still working. 1 means anything else.
- The command after `--` runs with your own permissions, not in the sandbox. The tests run as in `nytem test`.
- `.env`, `.git`, `target/`, `node_modules` and similar folders are not in the copy, so changes there are not seen. Things a tool did outside the project are not seen either.

## Run the agent

`do` runs the agent once, without the chat screen. (Its older name, `agent --goal "..."`, still works.) You give it a goal, and a model decides for itself, step by step, which tool to use next, reads what comes back, and writes a report.

```bash
nytem do
nytem do "check whether the new dependency is real"
```

Read-only, it can use these tools, and only these: `search`, `list_files`, `read_file`, `changed_files`, `read_diff`, `read_rules`, `rules_check`, `dependency_check`, and three that hand a job to another model call: `review_change`, `explain_change` and `check_written_rules` (the same jobs as the `review`, `explain` and `rules-review` commands, each one model call that sends the change to the model, credentials removed). The model chooses which, in what order, and when to stop. It prints each step as it happens.

After a job, these work without the AI: `nytem changes` shows what it changed, `nytem undo` puts that back, `nytem redo` brings it again, and `nytem test` runs your project's tests.

**By default it is autonomous:** it edits, deletes, runs commands and installs without asking. To change that:

```bash
nytem do "fix the failing test"        # autonomous (default)
nytem do --ask "fix the failing test"  # asks before each change (y = yes, n = no, a = yes to all)
nytem do --read-only                   # looks only
```

In the default and `--ask` modes it gets these extra tools: `write_file`, `replace_text`, `insert_text`, `delete_path` and `run_command`. Installing is done with `run_command`, for example `cargo add serde` or `npm install left-pad`.

- **A snapshot is taken before the first change**, in both change modes. `nytem undo` puts the last job back. Restore puts old files back and removes files the agent wrote, unless you changed them since. Files made by a program it ran stay. `.env`, `.git`, `target/`, `node_modules`, `.venv`, `venv` and `__pycache__` are not in snapshots. A project holds at most 50: when it is full, the agent's oldest snapshot is dropped, never one you took yourself.
- **Commands run in a sandbox on Linux and Mac.** They can write only in the project, the temporary folder and the folders where package managers keep downloads. They cannot read the usual places for keys and logins in your home folder, such as `.ssh`, `.aws` and browser profiles. A `pip` command may also write where Python keeps packages. They can still use the network, and they can change anything in the project. A command has no shell and stops after 10 minutes.
  - **Windows has no sandbox yet**, and neither do Linux systems older than kernel 5.13. There, commands run with your own permissions. `nytem doctor` and `/status` say which it is.
  - If a tool you trust does not work in it, put `NYTEM_SANDBOX=off` in your own settings file. A project's `.env` cannot do that.
  - Run as root (for example in a container), it protects less: a command may then read what other programs were started with.
- **One more try.** If the project's check passed before and fails after, the agent sees what failed and gets one more try. If the check still fails, everything is put back.
- **Refused in code, whatever the model says:** paths outside the project, `..`, symbolic links, `.git`, `.nytem`, `.env` files and key files (`.pem`, `.key`, `id_rsa` and similar); a list of programs (and programs that start other programs, such as `env` and `xargs`) that can wipe a disk or take over the machine (`sudo`, `format`, `dd`, `shutdown`), delete outside the snapshot (`rm`, `del`), send files out (`curl`, `wget`, `ssh`, `scp`), or run unchecked text (`sh`, `bash`, `cmd`, `powershell`); and `git push`, `git clean`, `git reset --hard`. The list is a guard against mistakes. It is not complete, and a program such as `python` could still do these things.
- Commands start without any environment variable whose name contains KEY, TOKEN, SECRET or PASSWORD, so they do not inherit your API keys.
- File contents it reads and the output of its commands are sent to the model, with credentials removed first. Text in a file can try to give the model orders. In autonomous mode that is a real risk, so do not point it at code you do not trust.
- A job can be up to 2,000 letters. For more, put the details in a file and name it.
- It stops after `--max-steps` steps: 60 by default with NVIDIA, Qwen, DeepSeek or Gemini, 25 with Groq or a model on your computer, and at most 80. With `--read-only` it is 8.
- **Big projects.** How much Nytem reads at once follows from the model. NVIDIA, Qwen, DeepSeek and Gemini get up to 160 KB in one step and 16 KB of a file at a time. Groq's free tier allows about 6 KB in one step and 3 KB of a file, so it suits small jobs, also inside a big project. In a test on a project of 18,000 lines, the free Groq models found and fixed an easy bug, but not a harder one. The free NVIDIA models fixed both. With NVIDIA it also added small new features that touch two files, with a test: 5 of 6 tries worked, and one ran out of steps. Larger features were not tested, so ask for those in parts. After a failed check the big model makes a new plan, up to three in one job. When some tests failed before the job began, the receipt says how many failed before and after. A job on a big project can use more than a million tokens, which matters for the paid models.
- **Hard jobs.** `NYTEM_POWER=high` lets the big model of NVIDIA, Qwen or DeepSeek do every step. It is stronger and slower, and with the paid ones it costs more.
- Limits are enforced in code, not left to the model: a fixed number of steps, a fixed tool list, and each tool checks its own input. `read_diff` serves only files in the change. `dependency_check` takes only `Cargo.toml`, `package.json` or `requirements.txt` inside the project, and does not follow links.
- Credentials are removed from the goal and from every tool result before they are sent. Every request stays within the provider's size limit, dropping the oldest results first.
- What it reads is sent to the model: the change and your written rules. A dependency check looks package names up on crates.io, npm or PyPI.
- On Groq's free tier the agent waits and retries when the rate limit is reached, so a run can take a few minutes.
- A model can be wrong or miss things. Read the report before you act on it. Exit code 1 if the agent stops before it finishes.

## Model settings

The [README](../README.md#models) lists the models. These settings go in your own settings file: `%APPDATA%\nytem\config.env` on Windows, `~/.config/nytem/config.env` elsewhere.

- **Paid, trial and local models are used only when you choose them.** `auto` never picks one, not even as a backup, and a project's `.env` cannot switch one on.
- **Qwen on Alibaba Cloud.** Use a key from the Singapore region of Model Studio. One job can make up to 25 calls, and thinking is billed too. New accounts may get a free amount: turn on "Free Quota Only" there if you do not want to be billed after it. Alibaba's new models cost less than the old ones:

  | Name | Good for | Price per million tokens, in and out |
  |---|---|---|
  | `qwen4-max` | Planning and hard problems (the default planner) | $1.50 and $4.50 |
  | `qwen4-35b-a3b` | The many small steps (the default quick model) | $0.06 and $0.36 |
  | `qwen3.8-max` | Heavy coding and maths | $2.00 and $6.00 |
  | `qwen3.8-27b` | Better on your own computer than here | $0.50 and $3.00 |

  Prices are from Alibaba's list for Singapore on 22 December 2026. They can change.
  - `qwen4-35b-a3b` looks around, searches and edits. `qwen4-max` writes the plan just before the first edit, does the reviews, and takes over if the quick one gives two unusable replies in a row.
  - Another planner: `QWEN_MODEL`. Another quick model: `QWEN_FAST_MODEL`. One model for everything: `QWEN_FAST_MODEL=off`. The cheapest: `QWEN_MODEL=qwen4-35b-a3b`.
  - Qwen3-Coder-480B is not on that list, so it is not offered here.
- **DeepSeek.** Get a key at https://platform.deepseek.com/api_keys. You pay in first, and jobs use up that balance.

  | Name | Good for | Price per million tokens, in and out |
  |---|---|---|
  | `deepseek-v4-pro` | Planning and hard problems (the default planner) | $0.66 and $1.98 |
  | `deepseek-flash` | The many small steps (the default quick model). This is V4.1 Flash 1214 | $0.15 and $0.60 |

  Prices are from DeepSeek's own list on 22 December 2026, and can change. They double at busy times: 01:00 to 04:00 and 06:00 to 10:00 UTC, Monday to Friday.
  - Another planner: `DEEPSEEK_MODEL`. Flash for everything: `DEEPSEEK_MODEL=deepseek-flash`. Pro for everything: `DEEPSEEK_FAST_MODEL=off`.
  - DeepSeek keeps data in China and may train on it unless you opt out. Do not use it with code that may not leave your company.
  - V4.1 Flash 1017, R1 and V3 are no longer offered by DeepSeek itself.
- **A daily limit for the paid models.** Nytem counts the tokens that Qwen and DeepSeek use together and stops at 1,000,000 a day. Change it with `NYTEM_DAILY_TOKENS` in your own settings file; `0` stops all use. `/status` shows today's count. A token is about four letters. This is a count of tokens, not of money, and a request that failed halfway may be billed without being counted, so set a limit at the provider too. The day changes at midnight UTC.
- **NVIDIA uses two models.** A quick one, `nvidia/nemotron-3.5-lightning-30b-a3b`, looks around, searches and edits. Just before the first edit a big one, `nvidia/nemotron-3-ultra-550b-a55b`, reads what was found and writes the plan. The big one also does the reviews, and takes over if the quick one gives two unusable replies in a row. A job that edits nothing needs no plan. When the big one gives no plan within 75 seconds, the work goes on without it.
  - Pick another model from the list with `/model` or `nytem model nvidia`. It is asked a small question first, and is not saved when it gives no answer within a minute. On 22 December 2026 Step 5, Kimi K3.1, MiniMax M3.1 and GLM 5.3 gave none.
  - By hand, another planner: `NVIDIA_MODEL=nvidia/nemotron-3.5-super-vl-120b-a12b`. Another quick model: `NVIDIA_FAST_MODEL`. One model for everything: `NVIDIA_FAST_MODEL=off`.
  - It is a free trial for testing, with a limit of about 40 requests a minute. NVIDIA records what is sent, so do not use it with private code.
- **On your own computer.** Install Ollama, set its context length to 32k or more (`OLLAMA_CONTEXT_LENGTH=32768`; it can start much smaller, and then cuts off what it is sent), and run `ollama pull qwen4:35b-a3b`. The download is about 37 GB, and it needs about 25 GB of memory to spare. `NYTEM_LOCAL_MODEL=qwen3.8:27b` is a smaller download (about 18 GB) for one graphics card. `NYTEM_LOCAL_MODEL` takes any other name too, and `NYTEM_LOCAL_PORT` another port. Only this computer can be used, and Ollama's cloud models are refused.
- **Not tested yet with the real services:** the Qwen, DeepSeek and local models were tested against stand-ins only. NVIDIA and Groq were tested on small real jobs.

The free cloud models:

- **Groq (free tier), the default.** Create a free key yourself at https://console.groq.com and put `GROQ_API_KEY` in `.env`. The default model is `qwen/qwen3.8-27b`. It is on Groq's own model list, and it followed this program's edit instructions in testing. The biggest free one, `openai/gpt-oss-120b`, makes the plan before the first edit, or takes over when the default one gets stuck or reaches its limit for the minute. On the free tier that limit often comes after about 4 steps, so the big model then makes the edits. The screen says when it changes. With `NYTEM_PROVIDER=groq` it only plans: nothing takes over.
  - The free tier allowed 100 requests a day and 8,000 tokens a minute for each model on 22 December 2026. A job took about 9 to 11 requests in testing, so expect roughly 10 jobs a day. Groq can change this: see https://console.groq.com/settings/limits.
  - One model for everything: `NYTEM_POWER=high` (GPT-OSS 120B), `NYTEM_POWER=low` (GPT-OSS 20B), or name one with `GROQ_MODEL`.
- **Gemini (free tier).** Create a free key in [Google AI Studio](https://aistudio.google.com) and set `NYTEM_PROVIDER=gemini`, `GEMINI_API_KEY`, and `GEMINI_MODEL` (copy a current model name from AI Studio, such as `gemini-3.5-flash-lite`; some models have tighter daily free limits or temporary high-demand errors, so switch to another free model if one is busy). Put these in `%APPDATA%\nytem\config.env` on Windows, `~/.config/nytem/config.env` on Mac/Linux, or a `.env` file in your project (keep `.env` in `.gitignore`).
- **Power level.** The models run on the provider's computers, so your own PC's size does not matter. `NYTEM_POWER=high` uses the largest free model (`openai/gpt-oss-120b`), `balanced` (default) uses `qwen/qwen3.8-27b`, and `low` uses the lightest and quickest (`openai/gpt-oss-20b`). `GROQ_MODEL` overrides it. `/model` shows which one is answering.
- **`NYTEM_PROVIDER=auto` (the default).** Uses Groq first. If it is rate-limited or keeps giving unusable replies, a second free model takes over (Gemini if you set it up, otherwise the second Groq model), and the screen tells you. When a free model hits its limit mid-run, the two models take turns. A daily limit is not waited for, because it will not clear in a minute.
- **Offline mode.** `nytem --local-only ...` or `NYTEM_LOCAL_ONLY=1` uses no cloud model and asks no package registry, so Nytem itself sends nothing out. The offline checks work (`rules`, `snapshot`, `restore`, `checks`), and so does a model on your own computer. A program the agent runs on your say-so can still use the network.

Nytem is an agent that checks, reviews, explains and edits a project and keeps safety snapshots. It is not a code generator.

## How the agent works like an engineer

The agent follows a few engineering habits, written into its instructions and checked by the program:

- It reads and finds the cause before it changes anything, and makes the smallest change that solves the goal.
- A snapshot is taken before the first change, so you can go back.
- **Proof before "done".** After it edits or deletes files, it may not finish until a command it ran has finished successfully (the tests or the build). A command that fails does not count, and neither does one that only looks around or installs, such as `ls`, `git diff` or `npm install`. If it tries, it is sent back once. If nothing can be run, it must say plainly that the work was not verified.
- It must not weaken or delete a test to make it pass, and its report says what it changed, what it ran and what that showed.

These habits are in the spirit of "agentic engineering" and of [pstack](https://flaviocopes.com/pstack) (a verification-first set of workflows for coding agents, as described in public write-ups; I have not read its source). Nytem does not include pstack's skills or code; the rules above are its own and are small.

## Review a change with a model

`review` sends the uncommitted change in a git repository to a model and prints its review.

```bash
nytem review --root path/to/repo
```

- **Free by default.** These two are free. [Model settings](#model-settings) lists the others:
  - `groq` (cloud, free tier): set `NYTEM_PROVIDER=groq` and `GROQ_API_KEY`. Create the key yourself at https://console.groq.com. The diff is sent to Groq, so check its data policy before reviewing private code. Set `GROQ_MODEL` to change the model (default `qwen/qwen3.8-27b`).
  - `gemini` (cloud, free tier): set `NYTEM_PROVIDER=gemini`, `GEMINI_API_KEY` (create it yourself in Google AI Studio) and `GEMINI_MODEL`. There is no built-in default model, because Google renames them: copy a current name from AI Studio (for example `gemini-3.5-flash-lite`). It uses Google's [OpenAI-compatible endpoint](https://ai.google.dev/gemini-api/docs/openai). Your code is sent to Google, so check its data policy. Free-tier rate and daily limits vary by model in AI Studio.
  - Anthropic is disabled in this build.
- Credentials are removed from the diff before it is sent. The diff is capped at 12 KB, because Groq's free tier allows only about 8,000 tokens a minute. A cut diff is reported.
- The command says which provider receives the diff before it runs.
- Settings can go in a `.env` file in the folder you run the command from. Copy `.env.example` to start. Only Nytem's own settings are taken from it (`NYTEM_...`, `GROQ_...`, `GEMINI_...`, `RUST_LOG`). It cannot choose a paid, trial or local model: that goes in your own settings file.

## Explain a change

`explain` writes a short summary of the uncommitted change for a reviewer, and lists what to check first.

```bash
nytem explain --root path/to/repo
```

- The list of files, with added and removed line counts, is counted by Nytem itself, not by the model.
- A model writes the rest: what the change does, up to five things to check first (each quotes the exact line), and what it could not judge. Line numbers it gives can be off by one or two, so trust the quoted line.
- Whole files are sent in order up to the provider's size limit (12 KB). The report says, for each file, whether the model saw all of it, part of it, or none of it.
- Credentials are removed before sending.
- New files that are not yet added to git (`git add`) are not part of the change. They are listed by name, and their contents are never read.
- With no change, nothing is sent.

## Check a change against written rules

`rules-review` sends your written rules and the uncommitted change to a model, and asks which rules the change breaks. It covers rules that `rules` cannot check because they are written as prose.

```bash
nytem rules-review --root path/to/repo
```

- It reads only these files in the project folder: `AGENTS.md`, `CLAUDE.md`, and the rule descriptions in `rules.toml`. No other file is read, and links are not followed.
- With none of those files, nothing is sent and no model is called.
- Credentials are removed from the rules and the diff before sending. The rules and the diff together stay within the provider's size cap.
- Each finding names the rule and quotes the offending line. The model's line numbers are often off by one or two, so trust the quoted line. A model can also be wrong, so read each finding before acting on it.
- It is a separate review from the agent that wrote the code, using the same provider settings as `review`.

## Check project rules

`rules` checks your project against the rules in `rules.toml`. Each rule is a pattern. Example:

```toml
[[rule]]
id = "no-debug-print"
description = "Remove debug printing before committing."
pattern = 'println!\('
files = ["rs"]
```

- Rules are patterns, so no AI model is needed. Rules written in prose, such as AGENTS.md or CLAUDE.md, are **not** checked. Turn each one into a pattern to enforce it.
- `files` limits a rule to some file types. Leave it out to check all text files.
- Build output, `.git`, `target/`, `node_modules/`, `.env`, `rules.toml` itself, and files over 2 MB are skipped.
- Exit code 1 if any line breaks a rule.

```bash
nytem rules --root path/to/project
```

## Run project checks

`checks` runs the commands listed in `checks.toml` at your project root, one after another. Example `checks.toml`:

```toml
[[check]]
name = "unit-tests"
command = ["cargo", "test", "--workspace"]
```

- Commands run without a shell, so text in the file cannot add extra commands.
- Each check stops after 10 minutes. A command that spawns its own children may leave them running for a moment after a timeout.
- The command lists what it will run first. Those commands are code from your project, and they can change files in it.
- Exit code 1 if any check fails, times out, or cannot start.

```bash
nytem checks --root path/to/project
```

## Check dependencies

`check-deps` reads a dependency file and checks each name against its public registry: crates.io (`Cargo.toml`), npm (`package.json`) or PyPI (`requirements.txt`). It reports names that do not exist, and names first published within 30 days.

```bash
nytem check-deps Cargo.toml
```

- Exit code 1 if any name is missing, invalid, or could not be checked. A recent name is a warning only.
- Only package names are sent, and only to those three registries. Requests go one at a time, one per second.
- Behind a proxy that inspects HTTPS, set `SSL_CERT_FILE` to a PEM bundle that includes the proxy's certificate. That file then replaces the built-in public roots.

## Scan a live website

`scan` checks a live website you own, or are allowed to test, for security loopholes a visitor can already see.

```bash
nytem scan https://example.com
```

It sends ordinary GET requests to pages the site already serves, then reports:

- the site served over HTTP instead of HTTPS, and missing HSTS
- missing security headers (Content-Security-Policy, clickjacking protection, `nosniff`, Referrer-Policy)
- cookies without the Secure, HttpOnly or SameSite flags
- a `Server` or `X-Powered-By` header that gives away the software version
- directory listing left on, and HTTPS pages that load something over HTTP
- an exposed `/.git/` repository or `/.env` file

Each finding says where it is, why it matters, and the smallest fix. Findings are ranked high, medium, low.

For a full write-up you can keep or share, add `--report`. With no path it writes `nytem-scan-report.md`; give a path to choose where.

```bash
nytem scan https://example.com --report
nytem scan https://example.com --report findings.md
```

The report has the site, when it ran, a summary of how many findings at each risk, then every finding grouped by risk with where it is, why it matters and the fix. It is written even when the scan exits 1, so you keep it.

The format follows the file name: `.md` writes Markdown, `.html` writes a styled page. For a client-ready PDF, write an `.html` report, open it in a browser, and Print → Save as PDF.

```bash
nytem scan https://example.com --report report.html
```

In the chat screen (`nytem`), the same scan is `/scan <url>`. It lists the findings on screen; for a report file use `nytem scan ... --report` from the command line.

### Combine with OWASP ZAP

Nytem's scan is passive: it finds configuration and exposure loopholes, not deep bugs like injection or broken auth, which need active testing. OWASP ZAP does that active testing. To put both in one report, run a ZAP scan, save its **JSON** report, then pass it to Nytem:

```bash
nytem scan https://example.com --zap zap.json --report report.html
```

Nytem folds ZAP's alerts in with its own findings and writes one report. ZAP's findings are marked `(ZAP)` so the reader can see which tool found each, and the report says it combines an active scan (ZAP) with Nytem's defensive scan. Nytem does not run ZAP for you; you run ZAP and give Nytem its report.

- Nytem is a **defensive** agent here: it only reads what the site already serves. It never sends attack payloads, logs in, guesses paths or tries to break in, so it cannot change or damage the site.
- Exit code 1 if any high or medium finding is seen.
- It asks you to confirm you are allowed to test the site. Add `--yes` to skip the question (only for a site you are allowed to test).
- In local-only mode (`--local-only` or `NYTEM_LOCAL_ONLY=1`) no site is contacted.
- This scan checks what it can see from outside; it cannot prove the whole site is safe. For deeper, attack-style testing, use a dedicated scanner such as OWASP ZAP.

## Snapshots

`snapshot` saves a copy of the working tree in `.nytem/snapshots/`. `restore <id>` shows what it would overwrite. Add `--yes` to make the changes. Restore deletes nothing except files the agent wrote after that snapshot, and only while they are unchanged; the preview lists them. `.env`, `.git` and `target/` are never copied, and snapshots are kept out of git.

```bash
nytem snapshot
nytem snapshots
nytem restore <id>        # dry run
nytem restore <id> --yes  # make the changes
```

## Use Nytem from Claude Code and other AI tools (MCP)

`nytem mcp --root path/to/project` runs Nytem as an MCP server on standard input and output, so tools that speak MCP can call it. It is started by the tool, not typed into.

```bash
# Claude Code (run from your project folder):
claude mcp add nytem -- nytem mcp --root . --prove
```

Other tools that take an MCP server entry use the same command: `nytem` with the arguments `mcp --root <folder> --prove`. If the tool does not find it on Windows, use the full path to `nytem.exe`. The [README](../README.md#use-it-in-your-editor) has the lines for Codex, Cursor, VS Code and Antigravity. The key that `nytem setup` saved is used, so none goes in these files.

- **With `--prove`** there are two more tools. `prove_start` runs your project's tests and saves a copy of the files. `prove_finish` runs them again and returns the receipt, the same as `nytem prove`. The tests can be code that the AI just wrote, and they run without your tool asking you about that command, so this is off unless you add `--prove`. The AI cannot put files back or start over on top of broken work; only you can.
- **Tests can take longer than a tool waits.** By their own documents, Codex waits 5 minutes (`tool_timeout_sec`) and Antigravity 3 (`timeoutSeconds`). Nytem allows a check 10 minutes and runs a failing one twice, so 1800 seconds is safe.
- Tools always offered: `snapshot`, `list_snapshots`, `restore_preview`, `check_rules`, `check_dependencies`, `review_change`, `explain_change`, `check_written_rules` and `investigate` (the read-only agent).
- It never edits or deletes project files. Without `--prove` it never runs project commands. It writes only snapshots, in `.nytem/snapshots`. A restore is a preview only: you apply it yourself with `nytem restore`.
- The caller cannot pick another folder: it works on the one `--root` given at start.
- Tools that use a model send the uncommitted change to the model you configured, with credentials removed. Results have credentials removed too.
- Standard output carries only protocol messages. Logs go to standard error.

## Run capabilities side by side

`run` runs read-only capabilities at the same time. Each step is `capability=input`:

```bash
nytem run dependency-check=Cargo.toml rules-check=path/to/project
```

- Up to 4 steps run at once, and a plan holds at most 20 steps. Each step has 60 seconds.
- A step that finds problems still completes, so read its report. The command exits 1 only if a step could not run.
- Every start is logged with its reason. Run with `RUST_LOG=info` to see them.
- Only read-only capabilities are available. Checks that run commands or change files need an approval step first, and are not included yet.

## For contributors

Repository checks, from the project's own folder (on Windows, use `py -3` in place of `python3`):

```bash
python3 tools/check_skill.py .
python3 -m unittest discover -s tools
```

**Making a release (maintainers):** set the version in `Cargo.toml`, then push the matching tag (for example `v0.3.0`). The `release` workflow builds all three downloads, signs them, and stops if the tag and the version differ.

The developer problems this project started from, with their evidence, are in [`problems.json`](../problems.json). The earlier research skill was removed; its last commit is tagged `research-tool-final`.
