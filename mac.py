import argparse
import json
import os
import plistlib
import secrets
import shutil
import subprocess
import sys
from pathlib import Path

import uvicorn

from voice import create_app

directory = Path.home() / ".config" / "herdr-voice-mcp"
settings = directory / "config.json"
label = "local.herdr-voice-mcp"
plist = Path.home() / "Library" / "LaunchAgents" / f"{label}.plist"


def install():
    herdr = shutil.which("herdr")
    if not herdr:
        raise SystemExit("Install Herdr first")
    plist.parent.mkdir(parents=True, exist_ok=True)
    job = {
        "Label": label,
        "ProgramArguments": [sys.executable, str(Path(__file__).resolve()), "serve"],
        "EnvironmentVariables": {"PATH": f"{Path(herdr).parent}:/usr/bin:/bin"},
        "RunAtLoad": True,
        "KeepAlive": True,
        "ThrottleInterval": 15,
        "StandardErrorPath": str(directory / "server.log"),
    }
    plist.write_bytes(plistlib.dumps(job))
    domain = f"gui/{os.getuid()}"
    subprocess.run(
        ["launchctl", "bootout", f"{domain}/{label}"],
        check=False,
        stderr=subprocess.DEVNULL,
    )
    subprocess.run(["launchctl", "bootstrap", domain, str(plist)], check=True)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="action", required=True)
    init = commands.add_parser("init")
    init.add_argument("machine", choices=["home", "work"])
    for command in ("serve", "install", "url", "rotate"):
        commands.add_parser(command)
    args = parser.parse_args()
    if args.action == "init":
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        config = {
            "machine": args.machine,
            "session": "default",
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
    config = json.loads(settings.read_text())
    token = (directory / "secret").read_text().strip()
    if (
        config["machine"] not in ("home", "work")
        or not isinstance(config["writable"], list)
        or not set(config["writable"]).issubset(config["agents"])
    ):
        raise SystemExit("Check machine and writable aliases")
    app = create_app(**config, token=token, receipts=directory / "deliveries.sqlite")
    if args.action == "install":
        install()
    elif args.action == "url":
        if not config["public_host"]:
            raise SystemExit("Set public_host to your HTTPS hostname first")
        print(f"https://{config['public_host']}/{token}/mcp")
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
