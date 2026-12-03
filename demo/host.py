"""Run the Host tab demo: python3 demo/host.py PATH_TO_SETTINGS [--fail]."""

import argparse
import json
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time
import uuid


def publish(directory, state):
    pending = directory / "state.tmp"
    pending.write_text(json.dumps(state), encoding="utf-8")
    pending.replace(directory / "state.json")


def test_connection(endpoint, listening):
    try:
        with socket.create_connection(endpoint.getsockname(), timeout=1):
            if listening:
                peer, _ = endpoint.accept()
                peer.close()
        return {"ok": True, "message": "Connected to the loopback test server."}
    except OSError:
        return {"ok": False, "message": "Could not connect to the loopback test server."}


def receive(directory, state, endpoint, listening):
    for path in directory.glob("request-*.json"):
        try:
            request = json.loads(path.read_text(encoding="utf-8"))
            request_id = str(uuid.UUID(request["id"]))
            if (
                request["version"] == 1
                and request["session"] == state["session"]
                and request["action"] in state["actions"]
                and path.name == f"request-{request_id}.json"
                and request_id not in state["results"]
            ):
                result = test_connection(endpoint, listening)
                state["results"][request_id] = result
                state["values"]["connection.result"] = result["message"]
                publish(directory, state)
        except (KeyError, TypeError, ValueError, AttributeError):
            pass  # Discard a malformed request in this private session directory.
        path.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("settings", type=Path, help="Settings executable built with demo/schema.toml")
    parser.add_argument("--fail", action="store_true", help="Use a closed loopback port")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="settings-host-") as tmp, socket.socket() as endpoint:
        directory = Path(tmp)
        config = directory / "config.toml"
        shutil.copyfile(Path(__file__).with_name("config.toml"), config)
        endpoint.bind(("127.0.0.1", 0))
        if not args.fail:
            endpoint.listen()
        state = {
            "version": 1,
            "session": str(uuid.uuid4()),
            "values": {"connection.result": "No test has run."},
            "actions": ["connection.test"],
            "results": {},
        }
        publish(directory, state)
        child = subprocess.Popen([str(args.settings.resolve()), str(config), "--host-dir", tmp])
        try:
            while child.poll() is None:
                receive(directory, state, endpoint, not args.fail)
                publish(directory, state)
                time.sleep(0.5)
            return child.returncode
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait()


if __name__ == "__main__":
    raise SystemExit(main())
