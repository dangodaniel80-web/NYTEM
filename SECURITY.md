# Security

## Status

Triple M is an early-stage program that runs code, calls AI APIs and reads local files. The sections below say what it protects against and what it does not.

## Repo protections

- **Automatic check on every push and pull request** (`.github/workflows/check.yml`, using `tools/check_skill.py`). It fails if:
  - the repo holds anything outside a fixed list of top-level files and folders. This keeps out files a Claude Code plugin could run or load, such as a `.claude-plugin/` folder, `hooks/`, `.mcp.json` and `commands/`. Triple M is a program, not a plugin.
  - any text file contains invisible formatting characters or variation selectors
  - any text file contains something that looks like one of 15 common credential formats, including Groq keys
  - the root `LICENSE` file is missing
- **The check doesn't block anything by itself.** It marks a change as failing. Branch protection (step 1 of the checklist) is what stops a failing change from reaching `main`.
- **Locked-down automation.** The check runs with a read-only token.

## What the agent can and cannot do

The `agent` command runs a model in a loop. By default it is autonomous. With `--read-only` it can only read the uncommitted change, the written rules and dependency files. By default (autonomous) it can also read project files, write, replace text, delete, and run commands (which is how it installs). With `--ask` you approve each change. By default it does not ask. A snapshot is taken before the first change in both modes.

What is enforced in code: paths must be relative and inside the project, with no `..` and no symbolic links; `.git`, `.triple-m`, `.env` files and key files can be neither read nor changed; commands run with no shell, in the project folder, with a 2-minute limit and without environment variables whose names contain KEY, TOKEN, SECRET or PASSWORD; a list of dangerous programs is refused. Steps and model calls are capped. Credentials are removed from everything sent to the model.

**The sandbox (Linux and Mac).** The commands of the agent, and the project's own check, can write only in the project, the temporary folder and the download folders of package managers. They cannot read the usual places for keys and logins in your home folder. The system enforces this (Landlock on Linux, Seatbelt on Mac), also for programs that a command starts. If it should be there but cannot start, the command does not run. A project's `.env` cannot switch it off.

What it does not do:
- It does not limit the network, and a command can change or read anything in the project, its `.env` included.
- The list of hidden places is fixed. A key you keep somewhere else can be read.
- A `pip` command may also write where Python keeps packages, and a shared download folder could be filled with something bad.
- Windows has no sandbox yet, and neither does a Linux kernel older than 5.13. There a command runs with your own permissions.
- As root it is weaker: a command may read what other programs were started with.

A model can be steered by text inside the files it reads (prompt injection). It is autonomous by default, so use it on work you can recover.

## The browser window

`triple-m window` runs a small server that only this computer can reach. Every request needs a secret key, and requests from other websites or addressed to another name are refused. The link works once. The page never treats file contents or the model's words as page code. The full list of threats and defences is in `docs/superpowers/specs/2026-12-22-proof-and-window-design.md`. The last project and its receipt are kept in your settings folder (`last-window.json`), so Undo still works after a restart. It does not protect against a program that already runs as you, or a browser extension that may read every page.

## The project's own check

To prove its work, triple-m runs the project's tests before and after the agent changes something. Tests are code from the project, so in a project you did not write, look at them first. With `--ask` you are asked before they run. The refusal list applies to them too.

## Paid, trial and local models

These are used only when you choose them, in the window or in your own settings file. `auto` never uses one, even as a backup. A project's `.env` cannot choose one, give its key or change its address, and it cannot move you from one to a cloud model. The addresses are fixed in the program. Each reply has a size limit, and the paid ones together stop at a daily number of tokens (`TRIPLE_M_DAILY_TOKENS`, 1,000,000 unless you change it). That counts tokens, not money: set a limit with the provider too.

## Local-only mode

`--local-only` / `TRIPLE_M_LOCAL_ONLY=1` refuses every cloud model, registry lookups and known network-fetching install commands. A model on this computer (`TRIPLE_M_PROVIDER=local`) still works: only `127.0.0.1` can be used, any proxy is bypassed, and Ollama's cloud models are refused by name. It cannot stop a program you let the agent run from using the network on its own.
- **Installs from a hostile source.** The agent may install packages, but a command that installs from a web address, a git repository or a changed index or registry (for example `pip install --index-url http://...` or `npm install https://...`) is refused. Installing code always runs someone's code on your computer, so the agent only uses the normal registries and exact package names.

## Downloads

The release workflow signs each download with a GitHub build proof and checks it before publishing. The signature belongs to that build, so there is no key to keep or lose. It shows where a file was built, not that the code is free of mistakes. Downloads before v0.3.0 have no proof. How to check one is in the README. There is no paid Apple or Microsoft certificate yet, so Windows and Mac still show a warning.

## Maintainer checklist

These settings need the repo owner's GitHub account. Do them once.

1. **Protect `main`:**
   1. Go to Settings → Rules → Rulesets → New ruleset → New branch ruleset.
   2. Name it `protect-main`, set Enforcement to **Active**, and under Target branches add **Include default branch**.
   3. Tick **Restrict deletions** and **Block force pushes**.
   4. Tick **Require status checks to pass**, then add the check named `check`.
   5. Save.
2. **Turn on security features:** go to Settings → Security → Advanced Security (called "Code security" on some accounts) and enable:
   - **Private vulnerability reporting**
   - **Secret Protection**, also called Secret scanning
   - **Push protection**
   - **Dependabot alerts**
3. **Turn on two-factor login:** click your profile picture → Settings → Password and authentication → **Enable two-factor authentication**. Use an authenticator app or a security key, not SMS.
4. **Review every change** before merging.

## Reporting a vulnerability

Please **don't open a public issue** for security problems. Use GitHub's private reporting instead:
1. Go to this repo's **Security** tab.
2. Click **Report a vulnerability**.
3. Describe what you found and how to reproduce it.

## Supported versions

Only the newest release gets fixes.

## Security review notes

A review of the code found and fixed these. Each has a test.

- **Restore could write outside the project.** A planted `.triple-m/snapshots` folder in a cloned repository could name `.git/hooks/...` or `.env` in its manifest, or a symbolic link could point out of the project. Restore now refuses those names, and refuses to write through any symbolic link, before it writes anything.
- **Protected files reachable on Windows.** `.env::$DATA`, `.env.`, `.env ` and short names such as `ENV~1` name the protected file but passed a name check. Names with a colon, a trailing dot or space, or a `~number` are now refused.
- **Refusal list could be walked around.** `git -c alias.x=!sh x`, `git --git-dir=. push`, `env rm -rf`, `xargs`, `timeout`, `find -delete` and similar are now refused. The list is still only a guard against mistakes.
- **More secret formats are removed** before text is sent: OpenAI project keys, Stripe keys, GitLab and npm tokens, Google OAuth tokens, JSON web tokens, and `NAME_PASSWORD=value` style lines. Provider error messages are cleaned the same way. More environment variables are hidden from commands the agent runs (names containing AUTH, PASS, SESSION, DATABASE_URL and others).
- **Terminal escape codes.** Text from a model or a file could carry escape codes that hide or fake what the screen shows, including the approval question. Control characters are removed from everything shown, and from the approval text.
- **A hostile `.env` could change settings.** Only the `.env` in the folder you run from is read, not those in parent folders, and only triple-m's own settings are taken from it. Before, it could also set the proxy and the trusted certificates, and so read your API key. It can still choose the model and the start mode, so look at it before you run triple-m in a project you did not write.
- **Resource use.** A command's captured output keeps only its last 512 KB. A project holds at most 50 snapshots, and `node_modules`, `.venv`, `venv` and `__pycache__` are not copied, so a snapshot can still be taken in a JavaScript or Python project.
- **Private keys were only half removed.** Only the first line of a private key was taken out, so the key itself could be sent to the model. The whole key is now removed, also when it is cut off or read in pieces. Quoted passwords in code and passwords in web addresses are removed too.
- **`cat .env` got around the file protection.** A command that names a protected file is now refused, and a protected file that was committed by mistake is left out of the diff. A program such as `python` can still open one.
- **Secrets could be overwritten.** The model sees `[REDACTED]` in place of a secret. Writing that text back into a file is now refused.
- **Snapshots could be committed.** `.triple-m` now ignores itself, so `git add .` does not pick up snapshots, which can hold files such as `.env.local`.

- **An undo record from the project itself.** The record of the last job is kept in your own settings folder. A project you downloaded cannot bring a false one.

Known limits: a command you allow can still do things the refusal list does not name (for example through `python`), and text inside files can steer a model. Windows legacy console behaviour has not been tested here.
