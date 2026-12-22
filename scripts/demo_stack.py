"""The demo stack: a fresh database, the real `snd serve` with chat.enabled = true, and Caddy
serving the built web app and proxying /api/ and /m/ (the shape of deploy/Caddyfile, over plain
http on one local port).

  python3 scripts/demo_stack.py up      start it and leave it running (state in the work folder)
  python3 scripts/demo_stack.py down    stop it by PID and drop the database

Environment (nothing here is ever printed):
  DEMO_SUPERUSER_URL  postgres://user:password@host:port/postgres, creates, dumps and drops the database
  DEMO_PGBIN          the folder holding psql and pg_dump
  DEMO_CADDY          the caddy executable
  SND_BIN             the snd binary (default $CARGO_TARGET_DIR/debug/snd)
  DEMO_PORT           the public port (default 5590); snd listens on the next one, metrics on the one after
  DEMO_DB             the database name (default sn_demo, it must start with sn_demo; it is dropped on `down`)
  DEMO_CHAT           "off" starts the server with chat.enabled = false (default on)
  DEMO_WORK           the work folder (default: sn-demo in the system temp folder)
The web app must be built first (npm --prefix web run build). A harness bundle in $DEMO_WORK/harness
is served at /h/ (scripts/demo_flow.py builds it).
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parent.parent
PORT = int(os.environ.get("DEMO_PORT", "5590"))
DB = os.environ.get("DEMO_DB", "sn_demo")
WORK = Path(os.environ.get("DEMO_WORK") or Path(tempfile.gettempdir()) / "sn-demo")
ORIGIN = f"http://localhost:{PORT}"
SND_PORT = PORT + 1
EXE = "snd.exe" if os.name == "nt" else "snd"
STATE = WORK / "state.json"
CHAT_OFF = os.environ.get("DEMO_CHAT", "on") == "off"

if not re.fullmatch(r"sn_demo[a-z0-9_]*", DB):
    raise SystemExit("DEMO_DB must be a plain name starting with sn_demo")


def superuser():
    url = os.environ.get("DEMO_SUPERUSER_URL")
    if not url:
        raise SystemExit("set DEMO_SUPERUSER_URL")
    u = urlsplit(url)
    return u, {
        **os.environ,
        "PGPASSWORD": u.password or "",
    }


def pg(tool, args, database=None):
    u, env = superuser()
    exe = Path(os.environ["DEMO_PGBIN"]) / tool
    cmd = [str(exe), "-h", u.hostname, "-p", str(u.port or 5432), "-U", u.username]
    cmd += args if database is None else ["-d", database] + args
    return subprocess.run(cmd, env=env, capture_output=True, check=False)


def psql(sql, database="postgres"):
    run = pg("psql", ["-Atc", sql], database)
    if run.returncode != 0:
        raise RuntimeError("psql failed: " + run.stderr.decode(errors="replace").splitlines()[0][:200])
    return run.stdout.decode()


def dump(path):
    """A full plain SQL dump of the demo database (data and schema)."""
    run = pg("pg_dump", ["--format=plain", "--no-owner", "-f", str(path), DB])
    if run.returncode != 0:
        raise RuntimeError("pg_dump failed: " + run.stderr.decode(errors="replace").splitlines()[0][:200])


CADDYFILE = """{
	admin off
	auto_https off
}
:%(port)d {
	header Content-Security-Policy "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; media-src 'self' blob:; connect-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'self'"
	handle /api/* {
		reverse_proxy 127.0.0.1:%(snd)d
	}
	handle /m/* {
		reverse_proxy 127.0.0.1:%(snd)d
	}
	handle_path /h/* {
		root * "%(harness)s"
		file_server
	}
	handle /_app/* {
		root * "%(web)s"
		@immutable path /_app/immutable/*
		header @immutable Cache-Control "public, max-age=31536000, immutable"
		header /_app/version.json Cache-Control "no-cache"
		file_server
	}
	handle {
		root * "%(web)s"
		header Cache-Control "no-cache"
		@manifest path /manifest.webmanifest
		header @manifest Content-Type "application/manifest+json"
		try_files {path} /index.html
		file_server
	}
}
"""


def config():
    cfg = (ROOT / "deploy" / "dev.toml").read_text(encoding="utf8")
    cfg = cfg.replace('listen = "127.0.0.1:8080"', f'listen = "127.0.0.1:{SND_PORT}"')
    cfg = cfg.replace('metrics_listen = "127.0.0.1:9091"', f'metrics_listen = "127.0.0.1:{PORT + 2}"')
    cfg = cfg.replace("http://localhost:5173", ORIGIN)
    cfg = cfg.replace('root = "./var"', f'root = "{(WORK / "var").as_posix()}"')
    cfg = cfg.replace("http://localhost:8080/m/", f"{ORIGIN}/m/")
    # The demo signs up and logs in many users from one address; the chat rules keep the shipped
    # numbers, so the demo sees the same 429s a user would.
    for old, new in [
        ('action = "signup", key = "ip", per_hour = 5, burst = 2', 'action = "signup", key = "ip", per_hour = 500, burst = 100'),
        ('action = "login", key = "ip", per_hour = 30, burst = 10', 'action = "login", key = "ip", per_hour = 3000, burst = 100'),
        ('action = "device", key = "user", per_hour = 10, burst = 10', 'action = "device", key = "user", per_hour = 100, burst = 100'),
    ]:
        if old not in cfg:
            raise RuntimeError("deploy/dev.toml changed: " + old)
        cfg = cfg.replace(old, new)
    if "[chat]\nenabled = true" not in cfg:
        raise RuntimeError("deploy/dev.toml has chat disabled")
    if CHAT_OFF:
        cfg = cfg.replace("[chat]\nenabled = true", "[chat]\nenabled = false")
    return cfg


def db_urls():
    u, _ = superuser()
    host = f"{u.hostname}:{u.port or 5432}"
    return {
        "SND_DATABASE_URL": f"postgres://snd_app_test:snd_test@{host}/{DB}",
        "SND_MIGRATE_DATABASE_URL": f"postgres://snd_owner_test:snd_test@{host}/{DB}",
    }


def wait_for(url, seconds=40):
    end = time.time() + seconds
    while time.time() < end:
        try:
            with urllib.request.urlopen(url, timeout=2) as r:
                if r.status < 500:
                    return True
        except Exception:
            time.sleep(0.3)
    return False


def up():
    if STATE.exists():
        raise SystemExit("already up, run down first")
    WORK.mkdir(parents=True, exist_ok=True)
    (WORK / "var").mkdir(exist_ok=True)
    web = ROOT / "web" / "build"
    if not (web / "index.html").exists():
        raise SystemExit("build the web app first")
    psql(f"DROP DATABASE IF EXISTS {DB} WITH (FORCE)")
    psql(f"CREATE DATABASE {DB} OWNER sn_owner")
    (WORK / "snd.toml").write_text(config(), encoding="utf8")
    (WORK / "Caddyfile").write_text(
        CADDYFILE
        % {"port": PORT, "snd": SND_PORT, "web": web.as_posix(), "harness": (WORK / "harness").as_posix()}, encoding="utf8"
    )
    snd = os.environ.get("SND_BIN") or str(Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "debug" / EXE)
    env = {**os.environ, **db_urls(), "RUST_LOG": "info"}
    migrated = subprocess.run([snd, "migrate", "--config", str(WORK / "snd.toml")], env=env, capture_output=True)
    if migrated.returncode != 0:
        raise SystemExit("migrate failed: " + migrated.stderr.decode(errors="replace")[:300])
    log = open(WORK / "snd.log", "wb")
    server = subprocess.Popen([snd, "serve", "--config", str(WORK / "snd.toml")], env=env, stdout=log, stderr=log)
    STATE.write_text(json.dumps({"snd": server.pid}), encoding="utf8")
    caddy = subprocess.Popen(
        [os.environ["DEMO_CADDY"], "run", "--config", str(WORK / "Caddyfile"), "--adapter", "caddyfile"],
        stdout=open(WORK / "caddy.log", "wb"),
        stderr=subprocess.STDOUT,
    )
    STATE.write_text(json.dumps({"snd": server.pid, "caddy": caddy.pid}), encoding="utf8")
    if not (wait_for(f"http://127.0.0.1:{SND_PORT}/api/v1/meta") and wait_for(f"{ORIGIN}/api/v1/meta")):
        down()
        raise SystemExit("the stack did not come up, see " + str(WORK))
    print(f"up: {ORIGIN}  snd pid {server.pid}  caddy pid {caddy.pid}")


def kill(pid):
    if os.name == "nt":
        subprocess.run(["taskkill", "/PID", str(pid), "/F"], capture_output=True)
    else:
        os.kill(pid, 15)


def down(drop=True):
    if STATE.exists():
        for name, pid in json.loads(STATE.read_text(encoding="utf8")).items():
            kill(pid)
            print(f"stopped {name} pid {pid}")
        STATE.unlink()
    time.sleep(1)
    if drop:
        try:
            psql(f"DROP DATABASE IF EXISTS {DB} WITH (FORCE)")
            print(f"dropped {DB}")
        except Exception as e:  # noqa: BLE001
            print(f"could not drop {DB}: {e}")


def public_log(name):
    """A log of the stack with every line that holds a connection URL removed."""
    p = WORK / name
    if not p.exists():
        return ""
    return "\n".join(l for l in p.read_text(encoding="utf8", errors="replace").splitlines() if "postgres://" not in l)


if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.argv[1] not in ("up", "down"):
        raise SystemExit(__doc__)
    up() if sys.argv[1] == "up" else down()
    shutil.rmtree(WORK / "var", ignore_errors=True) if sys.argv[1] == "down" else None
