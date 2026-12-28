#!/usr/bin/env python3
"""Runs the built nytem binary in a fresh temporary folder and checks real behaviour.
Needs no network and no model. Usage: smoke.py PATH_TO_BINARY"""
import http.server, json, os, re, subprocess, sys, tempfile, threading, urllib.error, urllib.request

BIN = os.path.abspath(sys.argv[1])
failures = []


def run(args, cwd, env_extra=None):
    env = dict(os.environ, NO_COLOR="1", RUST_BACKTRACE="0")
    for k in ("NYTEM_LOCAL_ONLY", "NYTEM_PROVIDER", "GROQ_API_KEY", "GEMINI_API_KEY"):
        env.pop(k, None)
    env.update(env_extra or {})
    p = subprocess.run([BIN] + args, cwd=cwd, capture_output=True, text=True, env=env, timeout=120, stdin=subprocess.DEVNULL)
    return p.returncode, (p.stdout or "") + (p.stderr or "")


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name)
    if not ok:
        failures.append(name)
        print("   " + detail[:600].replace("\n", "\n   "))


root = tempfile.mkdtemp(prefix="tm smoke ")  # a space in the path on purpose
os.makedirs(os.path.join(root, "src"))
open(os.path.join(root, "src", "a.txt"), "w").write("hello\n")
open(os.path.join(root, ".env"), "w").write("SECRET=abc\n")
open(os.path.join(root, "rules.toml"), "w").write(
    '[[rule]]\nid = "no-todo"\ndescription = "No TODO."\npattern = "TODO"\nfiles = ["txt"]\n')

code, out = run(["list"], root)
check("list works", code == 0, out)

open(os.path.join(root, "manifest.json"), "w").write("mine\n")  # same name as nytem's own record
code, out = run(["snapshot", "--root", root], root)
check("snapshot is created", code == 0, out)
snaps = os.path.join(root, ".nytem", "snapshots")
ids = sorted(os.listdir(snaps)) if os.path.isdir(snaps) else []
check("snapshot is stored", len(ids) == 1, out)

check("snapshots stay out of git", os.path.isfile(os.path.join(root, ".nytem", ".gitignore")), out)

open(os.path.join(root, "src", "a.txt"), "w").write("changed\n")
open(os.path.join(root, "manifest.json"), "w").write("changed\n")
code, out = run(["restore", ids[0], "--root", root, "--yes"], root) if ids else (1, "no snapshot")
check("restore brings the file back", open(os.path.join(root, "src", "a.txt")).read() == "hello\n", out)
check("restore brings a manifest.json back", open(os.path.join(root, "manifest.json")).read() == "mine\n", out)
check("restore leaves .env alone", open(os.path.join(root, ".env")).read() == "SECRET=abc\n", out)

open(os.path.join(root, "src", "b.txt"), "w").write("TODO fix\n")
code, out = run(["rules", "--root", root], root)
check("rules finds a broken rule (exit 1)", code == 1 and "no-todo" in out, out)

open(os.path.join(root, "Cargo.toml"), "w").write('[package]\nname="x"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nserde = "1"\n')
code, out = run(["--local-only", "check-deps", os.path.join(root, "Cargo.toml")], root)
check("local-only refuses registry lookups", code != 0 and "ocal-only" in out, out)

code, out = run(["review", "--root", root], root, {"NYTEM_LOCAL_ONLY": "1", "NYTEM_PROVIDER": "groq", "GROQ_API_KEY": "x"})
check("local-only refuses a cloud model", code != 0 and "ocal-only" in out, out)

code, out = run(["agent", "--root", os.path.join(root, "nope-missing"), "--goal", "hi"], root)
check("a missing folder gives a clear error", code != 0 and "nope-missing" in out, out)

home = tempfile.mkdtemp(prefix="tm home ")
code, out = run(["doctor"], root, {"HOME": home, "APPDATA": home, "XDG_CONFIG_HOME": ""})
check("doctor without a key says how to fix it", code != 0 and "nytem setup" in out, out)

own = {"HOME": home, "APPDATA": home, "XDG_CONFIG_HOME": ""}
for command in ("changes", "undo", "redo"):
    code, out = run([command] + ([] if command == "changes" else ["--yes"]), root, own)
    check(f"{command} says so when there is nothing yet", code != 0 and "not changed anything" in out, out)
code, out = run(["undo"], root, own)
check("undo without a keyboard asks for --yes", code != 0 and "--yes" in out, out)
code, out = run(["model"], root, own)
check("model lists the choices and marks the paid one", code == 0 and "groq" in out and "Paid." in out, out)
code, out = run(["model", "banana"], root, own)
check("an unknown model is refused", code != 0 and "banana" in out, out)
code, out = run(["do", "hi", "--root", os.path.join(root, "nope-missing")], root, own)
check("do takes the job as plain words", code != 0 and "nope-missing" in out, out)
tested = tempfile.mkdtemp(prefix="tm test ")
code, out = run(["test", "--root", tested], root, own)
check("test says when there are no tests", code != 0 and "no tests" in out, out)
program = "python" if os.name == "nt" else "python3"
for wanted, text in ((0, "pass"), (1, "raise SystemExit(3)")):
    open(os.path.join(tested, "checks.toml"), "w").write(f'[[check]]\nname = "t"\ncommand = ["{program}", "-c", "{text}"]\n')
    code, out = run(["test", "--root", tested], root, own)
    check(f"test exits {wanted}", code == wanted and "Result:" in out, out)

# The whole way with a stand-in for the model: a job, then undo and redo from other starts.
work = tempfile.mkdtemp(prefix="tm job ")
calc = os.path.join(work, "calc.py")
open(calc, "w").write("def add(a, b):\n    return a - b\n")
open(os.path.join(work, "test_calc.py"), "w").write(
    "import unittest, calc\nclass T(unittest.TestCase):\n    def test(self): self.assertEqual(calc.add(1, 2), 3)\n")
open(os.path.join(work, "checks.toml"), "w").write(
    f'[[check]]\nname = "t"\ncommand = ["{program}", "-B", "-m", "unittest", "-q"]\n')
replies = [
    {"action": "search", "input": "RETURN A", "reason": "find it"},
    {"action": "replace_text", "path": "calc.py", "old": "a - b", "new": "a + b", "reason": "wrong sign"},
    {"action": "run_command", "command": [program, "-B", "-m", "unittest", "-q"], "reason": "prove it"},
    {"action": "finish", "report": "It adds now."},
]
asked = []


class Model(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        asked.append(self.rfile.read(int(self.headers["Content-Length"])).decode())
        reply = replies[min(len(asked), len(replies)) - 1]
        body = json.dumps({"choices": [{"message": {"content": json.dumps(reply)}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
threading.Thread(target=server.serve_forever, daemon=True).start()
local = dict(own, NYTEM_PROVIDER="local", NYTEM_LOCAL_PORT=str(server.server_port))
code, out = run(["do", "fix add", "--root", work], work, local)
fixed = "a + b" in open(calc).read()
check("a job is done and proven", code == 0 and fixed and "Proven fixed" in out, out)
check("search tells the model where a text is", len(asked) > 1 and "calc.py:2: return a - b" in asked[1], str(asked[1:2]))
for command, wanted in (("undo", "a - b"), ("redo", "a + b"), ("undo", "a - b")):
    code, out = run([command, "--root", work, "--yes"], work, own)
    check(f"{command} moves the files", code == 0 and wanted in open(calc).read(), out)
code, out = run(["changes", "--root", work], work, own)
check("changes shows the lines", code == 0 and "- " in out and "a + b" in out, out)
check("nothing about the job is kept in the project", sorted(os.listdir(os.path.join(work, ".nytem"))) == [".gitignore", "snapshots"], "")
server.shutdown()

# Work by another tool. "Another tool" is a small Python program here.
def other(text):
    return [sys.executable, "-c", f"open('calc.py', 'w').write({text!r})"]

good, bad = "def add(a, b):\n    return a + b\n", "def add(a, b):\n    return a - b\n"
code, out = run(["prove", "finish", "--root", work], work, own)
check("prove finish needs a start", code != 0 and "Nothing was started" in out, out)
code, out = run(["prove", "start", "--root", work], work, own)
check("prove start measures the project", code == 0 and "failed" in out, out)
open(calc, "w").write(good)
code, out = run(["prove", "finish", "--root", work], work, own)
check("work by another tool is proven", code == 0 and "Proven fixed" in out, out)
code, out = run(["prove", "run", "--root", work, "--"] + other(bad), work, own)
check("broken work is reported and left in place", code == 1 and "It broke something" in out and open(calc).read() == bad, out)
code, out = run(["undo", "--root", work, "--yes"], work, own)
check("undo puts another tool's work back", code == 0 and open(calc).read() == good, out)
code, out = run(["prove", "run", "--put-back", "--root", work, "--"] + other(bad), work, own)
check("--put-back puts broken work back and checks", code == 1 and "it is as before" in out and open(calc).read() == good, out)
code, out = run(["prove", "run", "--root", work, "--", "no-such-program-here"], work, own)
check("a command that is not there gives a clear error", code != 0 and "no-such-program-here could not be started" in out, out)

def ask(proc, name):
    proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": {}}}) + "\n")
    proc.stdin.flush()
    return proc.stdout.readline()

mcp = subprocess.Popen([BIN, "mcp", "--prove"], cwd=work, env=dict(os.environ, **own), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
timer = threading.Timer(60, mcp.kill)
timer.start()
try:
    first = ask(mcp, "prove_start")
    open(calc, "w").write(bad)
    second = ask(mcp, "prove_finish")
finally:
    timer.cancel()
    mcp.kill()
check("another AI tool gets a receipt over MCP", "Before: passed" in first and "It broke something" in second, first + second)
code, out = run(["undo", "--root", work, "--yes"], work, own)
check("and the person can put that work back", code == 0 and open(calc).read() == good, out)

hostile = tempfile.mkdtemp(prefix="tm env ")
open(os.path.join(hostile, ".env"), "w").write("SSL_CERT_FILE=/nope-planted.pem\nNYTEM_LOCAL_ONLY=1\n")
open(os.path.join(hostile, "requirements.txt"), "w").write("requests\n")
code, out = run(["check-deps", "requirements.txt"], hostile)
check("a project .env can set nytem's settings", code != 0 and "ocal-only" in out, out)
open(os.path.join(hostile, ".env"), "w").write("SSL_CERT_FILE=/nope-planted.pem\n")
open(os.path.join(hostile, "requirements.txt"), "w").write("\n")
code, out = run(["check-deps", "requirements.txt"], hostile)
check("a project .env cannot set anything else", "nope-planted" not in out, out)

# The security scan reads a live site over plain GET. A tiny local server stands in for one.
class _Bad(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass
    def do_GET(self):
        if self.path == "/.git/HEAD":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b"ref: refs/heads/main\n")
            return
        self.send_response(200)
        self.send_header("Set-Cookie", "sid=1")
        self.end_headers()
        self.wfile.write(b"<html>hi</html>")

bad = http.server.HTTPServer(("127.0.0.1", 0), _Bad)
threading.Thread(target=bad.serve_forever, daemon=True).start()
try:
    url = "http://127.0.0.1:%d" % bad.server_address[1]
    code, out = run(["scan", url, "--yes"], root)
    check("scan finds an exposed .git repo", "/.git/HEAD is public" in out, out)
    check("scan fails when it finds high or medium risks", code == 1, out)
    report_path = os.path.join(root, "scan-report.md")
    run(["scan", url, "--yes", "--report", report_path], root)
    report_text = open(report_path).read() if os.path.exists(report_path) else ""
    check("scan writes a report file", "# Security scan report" in report_text, report_text[:200])
    html_path = os.path.join(root, "scan-report.html")
    run(["scan", url, "--yes", "--report", html_path], root)
    html_text = open(html_path).read() if os.path.exists(html_path) else ""
    check("scan writes an HTML report for .html", html_text.startswith("<!doctype html>"), html_text[:80])
    zap_path = os.path.join(root, "zap.json")
    open(zap_path, "w").write('{"site":[{"@name":"s","alerts":[{"alert":"SQL Injection","riskcode":"3","desc":"<p>d</p>","solution":"<p>s</p>","instances":[{"uri":"u"}]}]}]}')
    combined = os.path.join(root, "combined.md")
    run(["scan", url, "--yes", "--zap", zap_path, "--report", combined], root)
    combined_text = open(combined).read() if os.path.exists(combined) else ""
    check("scan folds in a ZAP report", "(ZAP) SQL Injection" in combined_text and "combines two scans" in combined_text, combined_text[:200])
finally:
    bad.shutdown()

code, out = run(["scan", "not-a-web-address", "--yes"], root)
check("scan refuses a bad address", code == 1 and "http" in out.lower(), out)

code, out = run(["scan", "http://127.0.0.1:1"], root)
check("scan asks before running without --yes", code == 1 and "allowed to test" in out, out)

window = subprocess.Popen([BIN, "window", "--no-open", "--root", root], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, stdin=subprocess.DEVNULL)
timer = threading.Timer(30, window.kill)  # so a window that never prints its link cannot hang this
timer.start()
try:
    seen, link = "", None
    while not link:
        line = window.stdout.readline()
        if not line:
            break
        seen += line
        link = re.search(r"(http://127\.0\.0\.1:\d+)/#\w+", line)
    web = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    page = web.open(link.group(1) + "/", timeout=10).read().decode() if link else ""
    check("window serves its page on this computer", "Nytem" in page, seen)
    try:
        status = web.open(link.group(1) + "/api/state", timeout=10).status if link else 0
    except urllib.error.HTTPError as error:
        status = error.code
    check("window refuses a request without the key", status == 401, str(status))
finally:
    timer.cancel()
    window.kill()

print("\n%d failed" % len(failures))
sys.exit(1 if failures else 0)
