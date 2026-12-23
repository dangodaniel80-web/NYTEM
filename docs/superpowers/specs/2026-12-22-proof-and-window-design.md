# Proven, or put back: what makes Triple M different, and the browser window

Status: direction asked for by the owner on 2026-12-22 (a window for people who do not use a
terminal, and an agent unlike the usual coding tools). The details below are proposals to review.

## The difference
The usual coding agent edits your files and then tells you it worked. You trust it, or you check.
That is no use to somebody who cannot read the code.

Triple M does not try to write more code than those tools. It is the one that can be believed:

1. **The program measures, not the AI.** Before the agent's first change, triple-m runs the
   project's own check (its tests). After the last change it runs the same check again.
2. **You get a receipt.** What was run, before and after, which files changed. It is written by
   triple-m from what it measured. The AI's own words are kept apart from it.
3. **Broken work does not stay.** If the check passed before and fails after, your files are put
   back. The agent's version is kept as a snapshot, in case you want it.
4. **No marking its own homework.** If the agent changed the tests or how they are run, the
   receipt says so and does not call the work proven.
5. **It says when it does not know.** A project with no check gets "not proven", never "done".
6. **Only the run's own changes are put back.** triple-m records what the agent wrote and when its
   commands ran. A file changed by anybody else is left alone and named.

| Verdict | Before | After | What happens |
|---|---|---|---|
| Proven fixed | failed | passed | kept |
| Still working | passed | passed | kept; the receipt says this proves nothing broke, not that the goal was met |
| Still failing | failed | failed | kept, you decide |
| Broke something | passed | failed, or fewer tests pass | put back, then checked again |
| Not proven | no tests, or old tests were changed (only adding tests is fine) | | kept, you decide |
| Broke something (no tests) | links and data files fine | a new dead link or unreadable file | put back |

Limits: a check proves only what it tests. A program the agent runs can change things outside
the project, and putting files back does not undo that.

## The window
`triple-m window` starts a small server on this computer and opens the browser. It uses the same
core as the terminal, so it has the same guards. It starts in "ask me first" mode, because its
users are less likely to spot a bad change by reading it.

### What could go wrong, and what stops it
| Threat | Defence |
|---|---|
| Someone on the network connects | Listens on 127.0.0.1 only, on a port the system picks |
| Another website you visit sends commands to it | Every request needs a secret key in a header that a website cannot know; a foreign `Origin` is refused; no CORS headers are sent |
| A website points its own name at 127.0.0.1 (DNS rebinding) | The `Host` header must be exactly this address and port |
| Another user on the computer reads the link from the process list | The link holds a code that works once and is swapped for the key |
| The key leaks through history or logs | The code is after the `#`, which browsers do not send; the page removes it from the address bar |
| Text from a file or the AI runs as code in the page | The page only ever inserts plain text; a strict content policy blocks inline and outside scripts |
| Another site frames the page to steal clicks | Framing is refused |
| Your Groq key is read back | It can be saved, never fetched. It goes to Groq and your own settings file only |
| The folder picker shows too much | It returns folder names only, never file names or contents, and needs the key |
| The whole disk is chosen as a project | The home folder, shared folders such as Documents, and the disk itself are refused |
| A downloaded project brings its own false receipt | The last receipt is kept in your settings folder, never read from the project |
| It is left running | It stops after 15 minutes with no page open |

Not covered: a program already running as you can do anything you can. Browser extensions with
access to all pages can read this one too.

### Not in this version
A signed desktop app, an installer to double-click on a Mac, and more than one project at a time.
The installers add an icon that starts the window without a terminal.
