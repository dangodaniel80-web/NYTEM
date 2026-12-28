# Nytem

**Claude Code, Codex, Cursor and Antigravity write the code. Nytem checks it.**

Nytem (`nytem`) is a free proof tool for AI coding. Any AI tool changes your project. Nytem runs your tests before and after, writes a receipt of what really happened, and can put your files back if something broke. It also has a free AI agent of its own. It runs in your terminal, also the one inside VS Code, Cursor, JetBrains and other editors. It is an early version.

## Prove the work of any AI tool

Put `nytem prove run --` in front of the tool you use:

```bash
nytem prove run -- claude
```

Nytem tests your project and saves a copy of the files. Then your tool starts as always. When you leave it, Nytem tests again and shows a receipt like this:

```text
Receipt (measured by nytem, not written by the AI)
  check    npm test
  before   passed (40 passed, 0 failed)
  after    failed (38 passed, 2 failed)
  changed  src/cart.js
  verdict  It broke something. The check passed before and failed after.
```

If something broke, it asks whether to put the files back. The same works with `codex`, `agy` or any other program that runs in the terminal.

**For tools with their own window**, such as Cursor or Antigravity, run one line before the work and one after it:

```bash
nytem prove start
```

```bash
nytem prove finish
```

**Or let the AI tool do it by itself:** see [Use it in your editor](#use-it-in-your-editor).

This needs no key and no AI model, and Nytem sends nothing out. `nytem changes` shows every changed line, `nytem undo` puts the files back, and `nytem redo` brings them again. Nytem cannot tell the tool's edits from yours, so every file that changed since the start counts, and nothing is put back without your yes.

## How it works: proven, or put back

Many AI tools can run your tests too. But then the AI decides what to run and tells you how it went. Nytem does not ask you to take the AI's word for it. The list below is about its own agent. For other tools the measuring is the same, but you decide what is put back.

- **The program measures, not the AI.** Before the agent's first change, Nytem runs your project's own check (`checks.toml`, or the usual tests for Rust, JavaScript, Python, Go, Java, C#, C++ with CMake, Ruby, PHP, Swift, Elixir and Dart). After the last change it runs the same check again.
- **You get a receipt** of what was run, before and after, and which files changed. The AI does not write it.
- **Broken work does not stay.** If the check passed before and fails after, the agent gets one more try. If it still fails, or fewer tests pass than before, your files are put back and checked again. The agent's version is kept as a snapshot.
- **Your own edits are safe.** Files you change while it works, or after it, are left alone and named.
- **It watches for easy ways out.** If existing tests, their settings or the number of tests changed for the worse, the work is not called proven. New tests are fine: the receipt says how many were added, and that the AI wrote them. This also works when they are added to a test file that was there before, in JavaScript and TypeScript, Python, Rust, Go, Java, Kotlin, C#, C and C++, Ruby, PHP, Swift, Elixir and Dart, as long as nothing else in that file changed and the test tool says how many tests ran. If not, or in another language, it asks you to look.
- **It says when it does not know.** No tests means "not proven", never "done". A project without tests, such as a simple website, still gets basic checks: links that lead nowhere and data files that cannot be read.
- **Its commands are kept in the project.** On Linux and Mac they run in a sandbox: they cannot write elsewhere or read your keys. Windows does not have this yet.

A check proves only what it tests, and no program can spot every way to weaken a test. If you edit a file while a command of the agent is running, your edit can count as the command's; it is then kept in the snapshot of the agent's version. Putting files back does not undo things a program did outside your project. In read-only mode nothing changes, so there is no receipt.

## Install

**Mac (Apple chip) and Linux**, in the terminal:

```bash
curl -fsSL https://raw.githubusercontent.com/dangodaniel80-web/nytem/main/install/get.sh | sh
```

**Windows**, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/dangodaniel80-web/nytem/main/install/get.ps1 | iex
```

These download the latest release, check that it arrived whole, and install it for your user only. No admin rights are needed. You can read them first: [get.sh](install/get.sh) and [get.ps1](install/get.ps1).

**If you had Triple M:** that is the old name of Nytem. Run the line above. Your key, your settings and the saved copies of your projects keep working, and so does the command `triple-m`.

**To update**, run the same line again. On Windows this also works while Nytem is open: close that window and open it again to get the new version.

Then close the terminal, open a new one, and connect the free AI model. You need a free Groq key from https://console.groq.com (no card):

```bash
nytem setup
```

**What `setup` does:** it asks for your Groq key once. Nothing is shown while you type or paste it. It checks the key with Groq, then saves it in your own user folder (`%APPDATA%\nytem\config.env` on Windows, `~/.config/nytem/config.env` elsewhere). The key is not saved in a project, so it cannot be committed by accident, and it is never printed.

**Then, in any project folder:**

```bash
nytem
```

That opens the chat screen. Type `hello`, or tell it what to fix. It changes files without asking and takes a snapshot first. Type `/ask` if you want to be asked before each change.

If something does not work, `nytem doctor` says what is missing. You do **not** need Rust, Python or Node to run Nytem, but your own projects may need their tools.

## Commands

In the chat screen:

| Type | What it does |
|---|---|
| `/fix` | Find what is broken, fix it and prove it |
| `/check` | Find problems, change nothing |
| `/test` | Run your project's tests, without the AI |
| `/review` | Review your own uncommitted change |
| `/scan URL` | Scan a live website you are allowed to test |
| `/changes` | Show what the last job changed |
| `/undo`, `/redo` | Put it back, or bring it back again |
| `/ask`, `/auto`, `/read` | Ask first, do not ask, or only look |
| `/model` | See the AI models and switch |
| `/new` | Start a new conversation |
| `/status` | The mode, the model and the project |
| `/help` | The full list |

Without the chat screen:

```bash
nytem prove run -- claude
nytem do "fix the failing test"
nytem changes
nytem undo
nytem redo
nytem test
```

`nytem --help` lists the rest. Every command is explained in [the guide](docs/GUIDE.md).

## Try it on a practice project

Two small shops with bugs in them are in [`examples`](examples). [Corner Shop](examples/corner-shop) is a website in JavaScript that you can watch change while Nytem works. [Buggy Shop](examples/buggy-shop) is smaller.

## Scan a live website

Point Nytem at a website you own, or one you are allowed to test, and it lists the security loopholes a visitor can already see:

```bash
nytem scan https://example.com
```

It reports missing security headers, cookies without the right flags, old TLS, an exposed `.git` or `.env`, directory listing and more — each with where it is, why it matters, and the fix.

For a full write-up you can keep or share, add `--report`:

```bash
nytem scan https://example.com --report
```

That writes `nytem-scan-report.md` (or the path you give) with a summary and every finding grouped by risk.

For a client-ready **PDF**, give the report an `.html` name, open it in your browser, and Print → Save as PDF:

```bash
nytem scan https://example.com --report report.html
```

Nytem is a **defensive** agent here. It only sends ordinary GET requests to pages the site already serves. It never sends attacks, logs in, or tries to break in, so it cannot damage the site. It looks and reports; you do the fixing.

Only scan a site you own or have permission to test. For deeper, attack-style testing, use a dedicated scanner such as OWASP ZAP — then fold its JSON report into Nytem's for one combined write-up:

```bash
nytem scan https://example.com --zap zap.json --report report.html
```

## Use it in your editor

**In the terminal panel.** Open your project, open the terminal inside the editor, and type `nytem`:

- VS Code and Cursor: **Terminal → New Terminal**
- JetBrains (IntelliJ, PyCharm, WebStorm): **View → Tool Windows → Terminal**

If it says the command is not found, close the editor completely and open it again, so it sees the new program.

**From your AI tool (optional).** Your AI tool can ask Nytem for the proof by itself. It gets two tools: `prove_start` before the work and `prove_finish` after it. It can forget to call them, so you can also ask for it: "use nytem to prove your work". `nytem prove run` never forgets.

Claude Code, in your project folder:

```bash
claude mcp add nytem -- nytem mcp --root . --prove
```

Codex, in `~/.codex/config.toml`. The time is there because tests can take longer than Codex waits:

```toml
[mcp_servers.nytem]
command = "nytem"
args = ["mcp", "--root", "/full/path/to/your/project", "--prove"]
tool_timeout_sec = 1800
```

Antigravity, in `.agents/mcp_config.json` in your project:

```json
{
  "mcpServers": {
    "nytem": {
      "command": "nytem",
      "args": ["mcp", "--root", "/full/path/to/your/project", "--prove"],
      "timeoutSeconds": 1800
    }
  }
}
```

VS Code, in `.vscode/mcp.json`:

```json
{
  "servers": {
    "nytem": {
      "type": "stdio",
      "command": "nytem",
      "args": ["mcp", "--root", "${workspaceFolder}", "--prove"]
    }
  }
}
```

Cursor, in `.cursor/mcp.json`:

```json
{
  "mcpServers": {
    "nytem": {
      "command": "nytem",
      "args": ["mcp", "--root", "${workspaceFolder}", "--prove"]
    }
  }
}
```

These tools never change your project's files. With `--prove`, two of them run your project's tests, which can be code that the AI just wrote; leave `--prove` out if you do not want that. No key goes in these files. The proof needs none; the review tools use the model from `nytem setup`. These lines follow each tool's own documents, but we have not yet tried them inside every tool. More about them: [the guide](docs/GUIDE.md#use-nytem-from-claude-code-and-other-ai-tools-mcp).

## Models

Nytem starts with a free cloud model, and nothing costs money unless you turn it on yourself. To switch, type `/model` in the chat screen or `nytem model`, and pick a service and a model with the arrow keys.

| Name | Model | Cost | Where your code goes |
|---|---|---|---|
| `groq` | Qwen3.8-27B starts, GPT-OSS 120B plans or takes over, both on Groq. Gemini is the backup if you set it up | Free | Groq (or Google) |
| `local` | `qwen4:35b-a3b` with [Ollama](https://ollama.com) | Free | Stays on your computer |
| `qwen` | Qwen4 Max plans, Qwen4 35B does the steps | **Paid** | Alibaba Cloud |
| `deepseek` | DeepSeek V4 Pro plans, V4.1 Flash does the steps | **Paid** | DeepSeek, which keeps data in China |
| `nvidia` | Nemotron 3 Ultra plans, Nemotron 3.5 Lightning does the steps | Free trial, for testing only | NVIDIA, which may use it to improve its products |

- The paid, trial and local models are used only when you choose them, and a project cannot switch one on.
- The paid models stop at a daily limit that you can set. `/status` shows today's use.
- **Not tested yet with the real services:** the Qwen, DeepSeek and local models were tested against stand-ins only. NVIDIA and Groq were tested on small real jobs.
- Details, the Gemini setup and offline mode: [model settings](docs/GUIDE.md#model-settings).

## Prefer buttons? Use your browser

This is optional and free:

```bash
nytem window
```

This opens the same agent in your browser, with buttons instead of commands: paste your free Groq key, choose a project folder, and say what you want. It asks before each change, shows the receipt, and has one button to undo, also after a restart. It runs on your computer only and stops when no page has been open for 15 minutes. How it is protected: [the design](docs/superpowers/specs/2026-12-22-proof-and-window-design.md).

## Install by hand

1. Get the file for your system from the **Releases** page: `nytem-windows-x64.zip`, `nytem-macos-arm64.tar.gz` or `nytem-linux-x64.tar.gz`.
2. Unpack it. On Windows, double-click `install.cmd`. On a Mac or Linux, run `sh nytem/install.sh`.

This way also adds an icon that opens the browser window. Leave it out with `NYTEM_NO_ICON=1`, or `-NoIcon` on Windows.

### Check your download

Downloads from v0.3.0 on carry a free proof from GitHub that they were built from this project and not changed since. To check it, install the [GitHub CLI](https://cli.github.com), sign in with `gh auth login`, and use the name of your file:

```bash
gh attestation verify nytem-windows-x64.zip --repo dangodaniel80-web/nytem
```

The project was called `triple-m` when v0.4.0 and older were built, and the proof keeps that name. For those versions, end the command with `dangodaniel80-web/triple-m`.

If this fails, do not run the file. Each download also has a `.sha256` file next to it. The proof does not remove the warnings below.

**Warnings you may see** when you download with a browser: the program is not signed with a paid Apple or Microsoft certificate yet. Windows SmartScreen may say "unrecognized app": choose **More info**, then **Run anyway**. A Mac may say it cannot check the developer; the installer clears that mark for this one file.

## Build from source (for contributors)

You need Rust (stable). Install it from https://rustup.rs.

```bash
cargo build --release -p nytem-cli
```

The program is `target/release/nytem` (`nytem.exe` on Windows). Tests: `cargo test --workspace`.

## Safety

What it protects against, and what it does not: [SECURITY.md](SECURITY.md).

## License

Nytem is free and open source under the [MIT License](LICENSE).
