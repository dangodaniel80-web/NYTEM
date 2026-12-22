# Turning triple-m into a free app anyone can use — design (proposed, not approved)

Status: **proposed**. Nothing here is built. It needs the owner's approval first.
Written while the owner slept, from what they said in the conversation. Anything marked
"my call" is a default I chose; the owner can change it.

## Intent and why
triple-m is an autonomous AI agent for developers. It checks, reviews, explains and edits a
project, keeps safety snapshots, and never sends secrets anywhere. The owner wants it to be
**absolutely free**, usable by anyone, and easy to grow into a start-up later. The owner asked
whether to build a desktop app now. Their words: finish the setup, functions and requirements
"from the very downwards stuff to the upper ones" first, then the desktop app.

## Goals
- Free for every user, always: free cloud models only, no paid service in the path.
- Anyone can install it in one step on Windows, macOS and Linux.
- Safe by default: snapshot before change, command guard, secrets removed, nothing sent
  without the user knowing.
- The core stays separate from every front end, so a new front end is a small job.

## Non-goals
- No desktop app for now. Decided on 2026-12-22 by the owner: paid signing is too expensive, so triple-m
  is a terminal program that also runs in the terminals of editors. The browser window stays as an extra.
- Not a code generator. It checks, reviews, explains, edits and runs; it does not invent programs.
- No paid tier, no hosted service that costs money to run, no shared API key.
- ~~No local model server~~ Changed on 2026-12-22 by the owner: paid models and a model on your own
  computer are allowed, when the person turns them on. Free cloud models stay the default.

## Anti-goals (a failure even if it "works")
- A shared key or a hosted proxy that could be abused and costs money (my call: every user
  brings their own free key).
- An installer that asks for admin rights or phones home.
- A desktop window that has fewer safety checks than the command line.

## Constraints
- Free tiers have rate limits (Groq: about 8,000 tokens a minute; per-model daily limits) and
  their terms can change. Gemini's free limits and model names are unverified here.
- Only Windows, macOS and Linux CI is available; there is no way to test a real desktop
  window on a real desktop in this build environment.
- The owner merges every change; nothing ships without them.

## Approaches
**A. Command line + MCP first, desktop later (recommended).** Keep polishing what exists:
the `triple-m` program, the chat screen, the MCP server for Claude Code and other tools. Ship
signed-off Windows/macOS/Linux downloads from CI. Trade-off: no window to click, but developers
live in terminals and AI tools, and every fix helps every future front end.

**B. Desktop app now (native window, e.g. egui, or a webview shell, e.g. Tauri).** Trade-off:
doubles the surface to test and secure before the core is steady; I cannot see or click a
real window here, so bugs would reach the owner first. Both libraries exist but were not
tried here.

**C. A local web page (`triple-m serve` opens http://localhost in the browser).** One
front end that works on every OS, reuses the core, and could later be wrapped as a desktop
app. Trade-off: a local web server must be locked down (localhost only, a random token, no
cross-site requests), which is its own security work.

**My recommendation: A now, then C, then wrap C as the desktop app.** It reaches a window
without a second codebase, and the security work happens once.

## Start-up readiness (my call)
- License stays MIT; add a clear privacy statement: what is sent where, to which free provider.
- Bring-your-own-free-key setup guide (Groq, Gemini) so a new user is running in minutes.
- A first-run check that explains rate limits in plain words, and a `doctor` command that
  tests keys and the network.
- Release downloads from CI for all three systems, with checksums.
- A name and logo check before any public launch (not done).

## Open questions only the owner can answer
1. First users: developers only, or also people who do not use a terminal? (Decides whether
   the window comes sooner.)
2. Is the name "triple-m" final?
3. Any appetite for a paid add-on someday? (Today's design says never; say if that changes.)

## What is left to the builder
Order of work if approved: doctor command and first-run guide, release builds with checksums,
then `serve` (approach C) with a threat model written first.
