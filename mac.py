import argparse
import json
import os
import plistlib
import secrets
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

import uvicorn

from server import create_app, validate_names

directory = Path.home() / ".config" / "herdr-mcp"
settings = directory / "config.json"


def install(script, label, *commands):
    paths = []
    for command in commands:
        executable = shutil.which(command)
        if not executable:
            raise SystemExit(f"Install {command} first")
        paths.append(str(Path(executable).parent))
    plist = Path.home() / "Library" / "LaunchAgents" / f"{label}.plist"
    plist.parent.mkdir(parents=True, exist_ok=True)
    job = {
        "Label": label,
        "ProgramArguments": [sys.executable, str(Path(script).resolve()), "serve"],
        "EnvironmentVariables": {
            "PATH": ":".join(dict.fromkeys([*paths, "/usr/bin", "/bin"]))
        },
        "RunAtLoad": True,
        "KeepAlive": True,
        "ThrottleInterval": 15,
        "StandardErrorPath": str(directory / "server.log"),
    }
    domain = f"gui/{os.getuid()}"
    service = f"{domain}/{label}"

    def loaded():
        return (
            subprocess.run(
                ["launchctl", "print", service],
                check=False,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ).returncode
            == 0
        )

    data = plistlib.dumps(job)
    if loaded():
        if plist.exists() and plist.read_bytes() == data:
            subprocess.run(["launchctl", "kickstart", "-k", service], check=True)
            return
        subprocess.run(["launchctl", "bootout", service], check=True)
        for _ in range(50):
            if not loaded():
                break
            time.sleep(0.1)
        else:
            raise SystemExit("Previous launch agent has not stopped")
    plist.write_bytes(data)
    subprocess.run(["launchctl", "bootstrap", domain, str(plist)], check=True)


def load_config(path):
    config = json.loads(path.read_text())
    config.setdefault("tool_prefix", config["machine"])
    if not isinstance(config["writable"], list) or not set(config["writable"]).issubset(
        config["agents"]
    ):
        raise SystemExit("Check writable aliases")
    return config


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="action", required=True)
    init = commands.add_parser("init")
    init.add_argument(
        "machine", nargs="?", help="machine alias (default: short hostname)"
    )
    init.add_argument(
        "--prefix", default="", help="optional tool prefix, e.g. lab for lab_status"
    )
    url = commands.add_parser("url")
    url.add_argument(
        "--local",
        action="store_true",
        help="Use the loopback address even with a public host configured",
    )
    for command in ("serve", "install", "rotate"):
        commands.add_parser(command)
    args = parser.parse_args()
    if args.action == "init":
        machine = (
            args.machine
            if args.machine is not None
            else socket.gethostname().split(".")[0]
        )
        try:
            validate_names(machine, args.prefix)
        except ValueError as error:
            parser.error(str(error))
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        config = {
            "machine": machine,
            "tool_prefix": args.prefix,
            "session": "default",
            "discovery": "off",
            "agents": {},
            "writable": [],
            "public_host": None,
        }
        with settings.open("x") as file:
            json.dump(config, file, indent=2)
        print(settings)
    if args.action in ("init", "rotate"):
        with (directory / "secret.new").open("x") as file:
            file.write(secrets.token_urlsafe(32))
        (directory / "secret.new").replace(directory / "secret")
        return
    config = load_config(settings)
    token = (directory / "secret").read_text().strip()
    app = create_app(**config, token=token, receipts=directory / "deliveries.sqlite")
    if args.action == "install":
        commands = ["herdr"]
        if "claude" in config.get("session_send", []):
            help_text = subprocess.check_output(
                ["herdr", "agent", "prompt", "--help"],
                text=True,
                stderr=subprocess.STDOUT,
                timeout=10,
            )
            if "herdr agent prompt" not in help_text:
                raise SystemExit("Install a version of Herdr with agent prompt")
        if "codex" in config.get("session_send", []):
            subprocess.run(
                ["codex", "queue", "--help"],
                check=True,
                stdout=subprocess.DEVNULL,
                timeout=10,
            )
            commands.append("codex")
        install(__file__, "local.herdr-mcp", *commands)
    elif args.action == "url":
        host = config["public_host"]
        base = "http://127.0.0.1:8040" if args.local or not host else f"https://{host}"
        print(f"{base}/{token}/mcp")
    else:
        uvicorn.run(
            app,
            host="127.0.0.1",
            port=8040,
            access_log=False,
            proxy_headers=False,
            log_level="warning",
        )


if __name__ == "__main__":
    main()
