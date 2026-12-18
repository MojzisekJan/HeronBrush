"""Run an exported browser check with a local server and a disposable Edge profile."""
import argparse
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import subprocess
import tempfile
import threading
import time

EDGE = "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"


def run(build, output, timeout, query):
    if not (build / "index.html").is_file():
        raise SystemExit(f"Missing index.html in {build}")
    handler = partial(SimpleHTTPRequestHandler, directory=str(build))
    with tempfile.TemporaryDirectory(prefix="heron-check-") as work, \
            ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        url = f"http://127.0.0.1:{server.server_port}/index.html{query}"
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            log = Path(work) / "edge.log"
            with log.open("wb") as stream, log.open(errors="replace") as reader:
                process = subprocess.Popen([
                    EDGE, f"--user-data-dir={work}/profile", "--enable-logging=stderr", "--v=0",
                    "--no-first-run", "--no-default-browser-check", "--window-position=60,60",
                    "--window-size=1280,760", f"--app={url}",
                ], stderr=stream)
                try:
                    deadline = time.monotonic() + timeout
                    pending = ""
                    while True:
                        pending += reader.read()
                        lines = pending.split("\n")
                        pending = lines.pop()
                        for line in lines:
                            if any(word in line for word in ("HERON", "Uncaught", "Error")):
                                print(line)
                        if any("HERON done" in line for line in lines):
                            break
                        if process.poll() is not None or time.monotonic() >= deadline:
                            raise SystemExit("Browser check did not reach HERON done")
                        time.sleep(0.25)
                    subprocess.run(["osascript", "-e", 'tell application "System Events" to set '
                                    f'frontmost of (first process whose unix id is {process.pid}) to true'],
                                   check=True)
                    time.sleep(0.8)
                    subprocess.run(["screencapture", "-x", "-R60,60,1280,760", output], check=True)
                finally:
                    if process.poll() is None:
                        process.terminate()
                        try:
                            process.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            process.kill()
                            process.wait()
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("timeout", type=int, nargs="?", default=30)
    parser.add_argument("query", nargs="?", default="")
    args = parser.parse_args()
    run(args.build, args.output, args.timeout, args.query)
