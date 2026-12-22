# Triple M

Triple M (`triple-m`) is a free AI agent that changes your project, checks it, and puts your files back if the check shows that something broke. It runs in your terminal, also the one inside VS Code, Cursor, JetBrains and other editors. It is an early version.

## What makes it different: proven, or put back

Most AI coding tools change your files and then tell you it worked. triple-m does not ask you to take the AI's word for it.

- **The program measures, not the AI.** Before the agent's first change, triple-m runs your project's own check (`checks.toml`, or the usual tests for Rust, npm, Go and Python). After the last change it runs the same check again.
- **You get a receipt** of what was run, before and after, and which files changed. The AI does not write it.
- **Broken work does not stay.** If the check passed before and fails after, or fewer tests pass than before, your files are put back and checked again. The agent's version is kept as a snapshot.
- **Your own edits are safe.** Files you change while it works, or after it, are left alone and named.
- **It watches for easy ways out.** If existing tests, their settings or the number of tests changed for the worse, the work is not called proven.
- **It says when it does not know.** No tests means "not proven", never "done". A project without tests, such as a simple website, still gets basic checks: links that lead nowhere and data files that cannot be read.

A check proves only what it tests, and no program can spot every way to weaken a test. If you edit a file while a command of the agent is running, your edit can count as the command's; it is then kept in the snapshot of the agent's version. Putting files back does not undo things a program did outside your project. In read-only mode nothing changes, so there is no receipt.

## Install

**Mac (Apple chip) and Linux**, in the terminal:

```bash
curl -fsSL https://raw.githubusercontent.com/dangodaniel80-web/triple-m/main/install/get.sh | sh
```

**Windows**, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/dangodaniel80-web/triple-m/main/install/get.ps1 | iex
```

These download the latest release, check that it arrived whole, and install it for your user only. No admin rights are needed. You can read them first: [get.sh](install/get.sh) and [get.ps1](install/get.ps1).

Then close the terminal, open a new one, and connect the free AI model. You need a free Groq key from https://console.groq.com (no card):

```bash
triple-m setup
```

**What `setup` does:** it asks for your Groq key once. Nothing is shown while you type or paste it. It checks the key with Groq, then saves it in your own user folder (`%APPDATA%\triple-m\config.env` on Windows, `~/.config/triple-m/config.env` elsewhere). The key is not saved in a project, so it cannot be committed by accident, and it is never printed.

**Then, in any project folder:**

```bash
triple-m
```

That opens the chat screen. Type `hello`, or tell it what to fix. It changes files without asking and takes a snapshot first. Type `/ask` if you want to be asked before each change.

If something does not work, `triple-m doctor` says what is missing. You do **not** need Rust, Python or Node to run triple-m, but your own projects may need their tools.

## Use it in your editor

**In the terminal panel.** Open your project, open the terminal inside the editor, and type `triple-m`:

- VS Code and Cursor: **Terminal → New Terminal**
- JetBrains (IntelliJ, PyCharm, WebStorm): **View → Tool Windows → Terminal**

If it says the command is not found, close the editor completely and open it again, so it sees the new program.

**From the editor's own AI (optional).** The AI chat in your editor can use triple-m's checks and reviews. These tools only look: they do not change your project's files. Run `triple-m setup` first, then add one file to your project.

VS Code, in `.vscode/mcp.json`:

```json
{
  "servers": {
    "triple-m": {
      "type": "stdio",
      "command": "triple-m",
      "args": ["mcp", "--root", "${workspaceFolder}"]
    }
  }
}
```

Cursor, in `.cursor/mcp.json`:

```json
{
  "mcpServers": {
    "triple-m": {
      "command": "triple-m",
      "args": ["mcp", "--root", "${workspaceFolder}"]
    }
  }
}
```

No key goes in these files. More about these tools: [MCP](#use-triple-m-from-claude-code-and-other-ai-tools-mcp).

## Prefer buttons? Use your browser

This is optional and free:

```bash
triple-m window
```

This opens the same agent in your browser, with buttons instead of commands: paste your free Groq key, choose a project folder, and say what you want. It asks before each change, shows the receipt, and has one button to undo, also after a restart. It runs on your computer only and stops when no page has been open for 15 minutes. How it is protected: [the design](docs/superpowers/specs/2026-12-22-proof-and-window-design.md).

## Install by hand

1. Get the file for your system from the **Releases** page: `triple-m-windows-x64.zip`, `triple-m-macos-arm64.tar.gz` or `triple-m-linux-x64.tar.gz`.
2. Unpack it. On Windows, double-click `install.cmd`. On a Mac or Linux, run `sh triple-m/install.sh`.

This way also adds an icon that opens the browser window. Leave it out with `TRIPLE_M_NO_ICON=1`, or `-NoIcon` on Windows.

### Check your download

Downloads after v0.2.0 carry a free proof from GitHub that they were built from this project and not changed since. To check it, install the [GitHub CLI](https://cli.github.com), sign in with `gh auth login`, and use the name of your file:

```bash
gh attestation verify triple-m-windows-x64.zip --repo dangodaniel80-web/triple-m
```

If this fails, do not run the file. Each download also has a `.sha256` file next to it. The proof does not remove the warnings below.

**Warnings you may see** when you download with a browser: the program is not signed with a paid Apple or Microsoft certificate yet. Windows SmartScreen may say "unrecognized app": choose **More info**, then **Run anyway**. A Mac may say it cannot check the developer; the installer clears that mark for this one file.

**Making a release (maintainers):** set the version in `Cargo.toml`, then push the matching tag (for example `v0.2.0`). The `release` workflow builds all three downloads, and stops if the tag and the version differ.

## Build from source (for contributors)

You need Rust (stable). Install it from https://rustup.rs.

```bash
cargo build --release -p triple-m-cli
```

The program is `target/release/triple-m` (`triple-m.exe` on Windows). Tests: `cargo test --workspace`.

## Models

triple-m starts with a free cloud model, and nothing costs money unless you turn it on yourself. In the browser window, press **Model** at the top to change it. In the terminal, put the settings below in your own settings file (`%APPDATA%\triple-m\config.env` on Windows, `~/.config/triple-m/config.env` elsewhere).

| Setting | Model | Cost | Where your code goes |
|---|---|---|---|
| `TRIPLE_M_PROVIDER=auto` | Groq or Gemini | Free | Groq or Google |
| `TRIPLE_M_PROVIDER=local` | `qwen4:35b-a3b` with [Ollama](https://ollama.com) | Free | Stays on your computer |
| `TRIPLE_M_PROVIDER=qwen` and `QWEN_API_KEY` | `qwen4-max` | **Paid** | Alibaba Cloud |
| `TRIPLE_M_PROVIDER=nvidia` and `NVIDIA_API_KEY` | `nvidia/nemotron-3-ultra-550b-a55b` | Free trial, for testing only | NVIDIA, which may use it to improve its products |

- **Paid, trial and local models are used only when you choose them.** `auto` never picks one, not even as a backup, and a project's `.env` cannot switch one on.
- **Qwen on Alibaba Cloud.** Use a key from the Singapore region of Model Studio. One job can make up to 25 calls, and thinking is billed too. New accounts may get a free amount: turn on "Free Quota Only" there if you do not want to be billed after it. `QWEN_MODEL=qwen4-35b-a3b` is a much cheaper model on the same key.
- **On your own computer.** Install Ollama, set its context length to 32k or more (`OLLAMA_CONTEXT_LENGTH=32768`; it can start much smaller, and then cuts off what it is sent), and run `ollama pull qwen4:35b-a3b`. The download is about 37 GB, and it needs about 25 GB of memory to spare. `TRIPLE_M_LOCAL_MODEL` picks a smaller one, and `TRIPLE_M_LOCAL_PORT` another port. Only this computer can be used, and Ollama's cloud models are refused.
- **Not tested yet with the real services:** the Qwen, NVIDIA and local models were tested against stand-ins only.

The free cloud models:

- **Groq (free tier), the default.** Create a free key yourself at https://console.groq.com and put `GROQ_API_KEY` in `.env`. The default model is `qwen/qwen3.8-27b`. It is on Groq's own model list, and it followed this program's edit instructions in testing. `openai/gpt-oss-120b` is a second strong free model with its own daily limit.
- **Gemini (free tier).** Create a free key in [Google AI Studio](https://aistudio.google.com) and set `TRIPLE_M_PROVIDER=gemini`, `GEMINI_API_KEY`, and `GEMINI_MODEL` (copy a current model name from AI Studio, such as `gemini-3.5-flash-lite`; some models have tighter daily free limits or temporary high-demand errors, so switch to another free model if one is busy). Put these in `%APPDATA%\triple-m\config.env` on Windows, `~/.config/triple-m/config.env` on Mac/Linux, or a `.env` file in your project (keep `.env` in `.gitignore`).
- **Power level.** The models run on the provider's computers, so your own PC's size does not matter. `TRIPLE_M_POWER=high` uses the largest free model (`openai/gpt-oss-120b`), `balanced` (default) uses `qwen/qwen3.8-27b`, and `low` uses the lightest and quickest (`openai/gpt-oss-20b`). `GROQ_MODEL` overrides it. `/model` shows which one is answering.
- **`TRIPLE_M_PROVIDER=auto` (the default).** Uses Groq first. If it is rate-limited or keeps giving unusable replies, a second free model takes over (Gemini if you set it up, otherwise the second Groq model), and the screen tells you. When a free model hits its limit mid-run, the two models take turns. A daily limit is not waited for, because it will not clear in a minute.
- **Offline mode.** `triple-m --local-only ...` or `TRIPLE_M_LOCAL_ONLY=1` uses no cloud model and asks no package registry, so triple-m itself sends nothing out. The offline checks work (`rules`, `snapshot`, `restore`, `checks`), and so does a model on your own computer. A program the agent runs on your say-so can still use the network.

triple-m is an agent that checks, reviews, explains and edits a project and keeps safety snapshots. It is not a code generator.

## How the agent works like an engineer

The agent follows a few engineering habits, written into its instructions and checked by the program:

- It reads and finds the cause before it changes anything, and makes the smallest change that solves the goal.
- A snapshot is taken before the first change, so you can go back.
- **Proof before "done".** After it edits or deletes files, it may not finish until a command it ran has finished successfully (the tests or the build). A command that fails does not count, and neither does one that only looks around or installs, such as `ls`, `git diff` or `npm install`. If it tries, it is sent back once. If nothing can be run, it must say plainly that the work was not verified.
- It must not weaken or delete a test to make it pass, and its report says what it changed, what it ran and what that showed.

These habits are in the spirit of "agentic engineering" and of [pstack](https://flaviocopes.com/pstack) (a verification-first set of workflows for coding agents, as described in public write-ups; I have not read its source). triple-m does not include pstack's skills or code; the rules above are its own and are small.

## Check dependencies

`check-deps` reads a dependency file and checks each name against its public registry: crates.io (`Cargo.toml`), npm (`package.json`) or PyPI (`requirements.txt`). It reports names that do not exist, and names first published within 30 days.

```bash
cargo run -p triple-m-cli -- check-deps Cargo.toml
```

- Exit code 1 if any name is missing, invalid, or could not be checked. A recent name is a warning only.
- Only package names are sent, and only to those three registries. Requests go one at a time, one per second.
- Behind a proxy that inspects HTTPS, set `SSL_CERT_FILE` to a PEM bundle that includes the proxy's certificate. That file then replaces the built-in public roots.

## Snapshots

`snapshot` saves a copy of the working tree in `.triple-m/snapshots/`. `restore <id>` shows what it would overwrite. Add `--yes` to make the changes. Restore deletes nothing except files the agent wrote after that snapshot, and only while they are unchanged; the preview lists them. `.env`, `.git` and `target/` are never copied, and snapshots are kept out of git.

```bash
cargo run -p triple-m-cli -- snapshot
cargo run -p triple-m-cli -- snapshots
cargo run -p triple-m-cli -- restore <id>        # dry run
cargo run -p triple-m-cli -- restore <id> --yes  # make the changes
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
cargo run -p triple-m-cli -- checks --root path/to/project
```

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
cargo run -p triple-m-cli -- rules --root path/to/project
```

## Run capabilities side by side

`run` runs read-only capabilities at the same time. Each step is `capability=input`:

```bash
cargo run -p triple-m-cli -- run dependency-check=Cargo.toml rules-check=path/to/project
```

- Up to 4 steps run at once, and a plan holds at most 20 steps. Each step has 60 seconds.
- A step that finds problems still completes, so read its report. The command exits 1 only if a step could not run.
- Every start is logged with its reason. Run with `RUST_LOG=info` to see them.
- Only read-only capabilities are available. Checks that run commands or change files need an approval step first, and are not included yet.

## Review a change with a model

`review` sends the uncommitted change in a git repository to a model and prints its review.

```bash
cargo run -p triple-m-cli -- review --root path/to/repo
```

- **Free by default.** These two are free. [Models](#models) lists the others:
  - `groq` (cloud, free tier): set `TRIPLE_M_PROVIDER=groq` and `GROQ_API_KEY`. Create the key yourself at https://console.groq.com. The diff is sent to Groq, so check its data policy before reviewing private code. Set `GROQ_MODEL` to change the model (default `qwen/qwen3.8-27b`).
  - `gemini` (cloud, free tier): set `TRIPLE_M_PROVIDER=gemini`, `GEMINI_API_KEY` (create it yourself in Google AI Studio) and `GEMINI_MODEL`. There is no built-in default model, because Google renames them: copy a current name from AI Studio (for example `gemini-3.5-flash-lite`). It uses Google's [OpenAI-compatible endpoint](https://ai.google.dev/gemini-api/docs/openai). Your code is sent to Google, so check its data policy. Free-tier rate and daily limits vary by model in AI Studio.
  - Anthropic is disabled in this build.
- Credentials are removed from the diff before it is sent. The diff is capped at 12 KB, because Groq's free tier allows only about 8,000 tokens a minute. A cut diff is reported.
- The command says which provider receives the diff before it runs.
- Settings can go in a `.env` file in the folder you run the command from. Copy `.env.example` to start. Only triple-m's own settings are taken from it (`TRIPLE_M_...`, `GROQ_...`, `GEMINI_...`, `RUST_LOG`). It cannot choose a paid, trial or local model: that goes in your own settings file.

## Check a change against written rules

`rules-review` sends your written rules and the uncommitted change to a model, and asks which rules the change breaks. It covers rules that `rules` cannot check because they are written as prose.

```bash
cargo run -p triple-m-cli -- rules-review --root path/to/repo
```

- It reads only these files in the project folder: `AGENTS.md`, `CLAUDE.md`, and the rule descriptions in `rules.toml`. No other file is read, and links are not followed.
- With none of those files, nothing is sent and no model is called.
- Credentials are removed from the rules and the diff before sending. The rules and the diff together stay within the provider's size cap.
- Each finding names the rule and quotes the offending line. The model's line numbers are often off by one or two, so trust the quoted line. A model can also be wrong, so read each finding before acting on it.
- It is a separate review from the agent that wrote the code, using the same provider settings as `review`.

## Use triple-m from Claude Code and other AI tools (MCP)

`triple-m mcp --root path/to/project` runs triple-m as an MCP server on standard input and output, so tools that speak MCP can call it. It is started by the tool, not typed into.

```bash
# Claude Code (run from your project folder; the model settings go in with -e):
claude mcp add triple-m -e TRIPLE_M_PROVIDER=groq -e GROQ_API_KEY=your-key -- triple-m mcp --root .
```

Other tools that take an MCP server entry use the same command: `triple-m` with the arguments `mcp --root <folder>`. Use the full path to `triple-m.exe` on Windows.

- Tools offered: `snapshot`, `list_snapshots`, `restore_preview`, `check_rules`, `check_dependencies`, `review_change`, `explain_change`, `check_written_rules` and `investigate` (the read-only agent).
- It never edits or deletes project files and never runs project commands. It writes only snapshots, in `.triple-m/snapshots`. A restore is a preview only: you apply it yourself with `triple-m restore`.
- The caller cannot pick another folder: it works on the one `--root` given at start.
- Tools that use a model send the uncommitted change to the model you configured, with credentials removed. Results have credentials removed too.
- Standard output carries only protocol messages. Logs go to standard error.

## Interactive screen

Run `triple-m` with no command (or `triple-m chat --root path/to/project`) to open a coloured, interactive screen. Type a goal in plain words and watch the agent work, step by step. The agent is the same one as the `do` command, with the same limits and the same snapshot before the first change.

- You can just talk to it. Greetings, questions and chat get a direct answer in a few words, and it remembers the last few messages. When you ask for a job, it does the work with its tools. It shows no model brand on screen; `/model` tells you which provider is answering and that your code goes there.
- It starts in **autonomous** mode: it changes things without asking, and takes a snapshot first. `/ask` makes it show each change and wait for one key: `y` yes, `n` no, `a` yes to all from now on. `/read` makes it look only. `/auto` goes back to autonomous. Set `TRIPLE_M_MODE=ask` (or `read`) in `.env` to start in another mode.
- **Jobs:** `/fix` finds what is broken, fixes it and proves it (`/fix src/` looks only there). `/check` does the same but only reports. `/test` runs your project's tests without the AI. `/review` reviews your own uncommitted change.
- **Undo:** `/changes` shows what the last job changed, line by line. `/undo` puts those files back and `/redo` brings the agent's version back. This still works after you close triple-m. `/snapshots` and `/restore ID` go back to an older copy of the whole project.
- **Other:** `/model` shows the AI models and switches between them, `/new` forgets the conversation, `/status`, `/steps N`, `/help`, `/quit`. Ctrl+C stops a job after its current step.
- The older names `/charge`, `/look` and `/fallback` still work.
- `/color coral|cyan|blue|violet|green|amber` changes the accent colour. Set `TRIPLE_M_COLOR` in `.env` to keep one. Set `NO_COLOR=1` for no colour.
- Each goal is a separate run: it does not remember the previous goal.
- Without a keyboard (for example when piped), changes are refused unless the mode is autonomous.

## Run the agent

`do` runs the agent once, without the chat screen. (Its older name, `agent --goal "..."`, still works.) You give it a goal, and a model decides for itself, step by step, which tool to use next, reads what comes back, and writes a report.

```bash
triple-m do
triple-m do "check whether the new dependency is real"
```

Read-only, it can use these tools, and only these: `changed_files`, `read_diff`, `read_rules`, `rules_check`, `dependency_check`, and three that hand a job to another model call: `review_change`, `explain_change` and `check_written_rules` (the same jobs as the `review`, `explain` and `rules-review` commands, each one model call that sends the change to the model, credentials removed). The model chooses which, in what order, and when to stop. It prints each step as it happens.

**By default it is autonomous:** it edits, deletes, runs commands and installs without asking. To change that:

```bash
triple-m do "fix the failing test"        # autonomous (default)
triple-m do --ask "fix the failing test"  # asks before each change (y = yes, n = no, a = yes to all)
triple-m do --read-only                   # looks only
```

In the default and `--ask` modes it gets these extra tools: `list_files`, `read_file`, `write_file`, `replace_text`, `delete_path` and `run_command`. Installing is done with `run_command`, for example `cargo add serde` or `npm install left-pad`.

- **A snapshot is taken before the first change**, in both change modes. `triple-m undo` puts the last job back. Restore puts old files back and removes files the agent wrote, unless you changed them since. Files made by a program it ran stay. `.env`, `.git`, `target/`, `node_modules`, `.venv`, `venv` and `__pycache__` are not in snapshots. A project holds at most 50: when it is full, the agent's oldest snapshot is dropped, never one you took yourself.
- **Not a sandbox.** A command runs with your own permissions, with no shell, in the project folder, for at most 2 minutes. A program can do more than a snapshot can undo, such as change files outside the project. Because it is autonomous by default, use it on a project you can afford to lose or have in git.
- **Refused in code, whatever the model says:** paths outside the project, `..`, symbolic links, `.git`, `.triple-m`, `.env` files and key files (`.pem`, `.key`, `id_rsa` and similar); a list of programs (and programs that start other programs, such as `env` and `xargs`) that can wipe a disk or take over the machine (`sudo`, `format`, `dd`, `shutdown`), delete outside the snapshot (`rm`, `del`), send files out (`curl`, `wget`, `ssh`, `scp`), or run unchecked text (`sh`, `bash`, `cmd`, `powershell`); and `git push`, `git clean`, `git reset --hard`. The list is a guard against mistakes. It is not complete, and a program such as `python` could still do these things.
- Commands start without any environment variable whose name contains KEY, TOKEN, SECRET or PASSWORD, so they do not inherit your API keys.
- File contents it reads and the output of its commands are sent to the model, with credentials removed first. Text in a file can try to give the model orders. In autonomous mode that is a real risk, so do not point it at code you do not trust.
- It stops after `--max-steps` steps (default 12, at most 25). With `--read-only` it is 8.
- Limits are enforced in code, not left to the model: a fixed number of steps, a fixed tool list, and each tool checks its own input. `read_diff` serves only files in the change. `dependency_check` takes only `Cargo.toml`, `package.json` or `requirements.txt` inside the project, and does not follow links.
- Credentials are removed from the goal and from every tool result before they are sent. Every request stays within the provider's size limit, dropping the oldest results first.
- What it reads is sent to the model: the change and your written rules. A dependency check looks package names up on crates.io, npm or PyPI.
- On Groq's free tier the agent waits and retries when the rate limit is reached, so a run can take a few minutes.
- A model can be wrong or miss things. Read the report before you act on it. Exit code 1 if the agent stops before it finishes.

## Explain a change

`explain` writes a short summary of the uncommitted change for a reviewer, and lists what to check first.

```bash
cargo run -p triple-m-cli -- explain --root path/to/repo
```

- The list of files, with added and removed line counts, is counted by triple-m itself, not by the model.
- A model writes the rest: what the change does, up to five things to check first (each quotes the exact line), and what it could not judge. Line numbers it gives can be off by one or two, so trust the quoted line.
- Whole files are sent in order up to the provider's size limit (12 KB). The report says, for each file, whether the model saw all of it, part of it, or none of it.
- Credentials are removed before sending.
- New files that are not yet added to git (`git add`) are not part of the change. They are listed by name, and their contents are never read.
- With no change, nothing is sent.

## Problems

The seven developer problems and their evidence are in [`problems.json`](problems.json).

## Security checks

Run the repository checker from the repo root:

```bash
python3 tools/check_skill.py .
python3 -m unittest discover -s tools
```

On Windows, use `py -3` in place of `python3`.

## Previous version

The earlier research skill was removed. It is kept in git history: the last commit with it is `408c3b8`, tagged `research-tool-final`.

```bash
git show 408c3b8:skills/triple-m/SKILL.md
```

## License

Triple M is free and open source under the [MIT License](LICENSE).
