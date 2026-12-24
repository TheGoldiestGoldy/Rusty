#!/usr/bin/env python3
"""Local-only browser interface for the bundled Rusty drum synthesis engine."""

import argparse
import hashlib
import json
import math
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import uuid
import webbrowser
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlsplit


SCRIPT_DIR = Path(__file__).resolve().parent
ENGINE = SCRIPT_DIR / "synth.py"
PAGE = SCRIPT_DIR.parent / "assets" / "creator.html"
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
import synth

GENRES = {
    "hip-hop": "Hip-Hop", "trap": "Trap", "house": "House", "techno": "Techno",
    "drum-and-bass": "Drum & Bass", "lo-fi": "Lo-Fi", "rock": "Rock",
    "industrial": "Industrial",
}
KEY_PATTERN = re.compile(r"[a-z0-9-]{1,120}\Z")
VOICE_PATTERN = re.compile(r"[a-z_]+_[0-9]{2}(?:_v[0-9]{3}_r[0-9]{2})?\.wav\Z")
DIAGNOSTIC_FILES = {"voices_24s.wav", "dynamics_12s.wav"}
MAX_SAMPLES = 1152
CONTENT_TYPES = {".json": "application/json", ".wav": "audio/wav"}


def settings_from(data):
    """Canonicalize bounded render inputs, including optional layered exports."""
    if not isinstance(data, dict):
        raise ValueError("Settings must be a JSON object.")
    extra = set(data) - {"genre", "machine", "seed", "variations", "velocity_layers",
                         "round_robins", "strike_position", "hardness", "diagnostics"}
    if extra:
        raise ValueError("Unsupported settings: " + ", ".join(sorted(extra)))
    genre = data.get("genre", "rock")
    if not isinstance(genre, str) or genre not in GENRES:
        raise ValueError("Choose one of the eight listed genres.")
    result = {"genre": genre}
    for name, default, low, high in (
        ("machine", 50, 0, 100), ("seed", 42, -2147483648, 2147483647),
        ("variations", 2, 1, 8),
        ("round_robins", 1, 1, 4),
    ):
        value = data.get(name, default)
        if isinstance(value, bool) or not isinstance(value, int) or not low <= value <= high:
            raise ValueError(f"{name} must be an integer from {low} to {high}.")
        result[name] = value
    layers = data.get("velocity_layers")
    if layers is None:
        layers = [127]
    if (not isinstance(layers, list) or not 1 <= len(layers) <= 6
            or any(isinstance(v, bool) or not isinstance(v, int) or not 1 <= v <= 127 for v in layers)
            or len(set(layers)) != len(layers) or 127 not in layers):
        raise ValueError("velocity_layers must contain 1–6 unique MIDI values from 1 to 127, including 127.")
    result["velocity_layers"] = sorted(layers)
    for name, default in (("strike_position", .35), ("hardness", .5)):
        value = data.get(name, default)
        if (isinstance(value, bool) or not isinstance(value, (int, float))
                or not math.isfinite(value) or not 0 <= value <= 1):
            raise ValueError(f"{name} must be a finite number from 0 to 1.")
        result[name] = float(value)
    diagnostics = data.get("diagnostics", False)
    if not isinstance(diagnostics, bool):
        raise ValueError("diagnostics must be true or false.")
    result["diagnostics"] = diagnostics
    sample_count = 12 * result["variations"] * len(layers) * result["round_robins"]
    if sample_count > MAX_SAMPLES:
        raise ValueError(f"This combination exports {sample_count} samples; choose at most {MAX_SAMPLES} per kit.")
    return result


def query_settings(query):
    values = parse_qs(query, keep_blank_values=True)
    data = {}
    for key, entries in values.items():
        if len(entries) != 1:
            raise ValueError("Each setting may appear only once.")
        try:
            value = entries[0]
            if key == "genre":
                data[key] = value
            elif key == "velocity_layers":
                data[key] = [int(item) for item in value.split(",")]
            elif key in ("strike_position", "hardness"):
                data[key] = float(value)
            elif key == "diagnostics":
                if value not in ("true", "false", "1", "0"):
                    raise ValueError
                data[key] = value in ("true", "1")
            else:
                data[key] = int(value)
        except ValueError:
            raise ValueError(f"Invalid value for {key}.") from None
    return settings_from(data)


def cache_key(settings):
    settings = settings_from(settings)
    engine_hash = synth.engine_fingerprint()
    payload = json.dumps(settings, sort_keys=True, separators=(",", ":"))
    digest = hashlib.sha256((engine_hash + payload).encode()).hexdigest()[:12]
    key = (f"{settings['genre']}-m{settings['machine']:03d}-s{settings['seed']}"
           f"-v{settings['variations']}-{digest}")
    return key, engine_hash


class CreatorServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, address, output):
        super().__init__(address, CreatorHandler)
        self.output = output.resolve()
        self.output.mkdir(parents=True, exist_ok=True)
        self.jobs = {}
        self.verified_results = {}
        self.state_lock = threading.Lock()
        self.active_job = None
        self.active_process = None
        self.stopping = False
        manifest = SCRIPT_DIR.parents[2] / "plugin.json"
        try:
            self.version = json.loads(manifest.read_text())["version"]
        except (OSError, ValueError, KeyError):
            self.version = "local"

    def result(self, key):
        """Validate complete exports once per file-stat signature; expose explicit members only."""
        if not KEY_PATTERN.fullmatch(key):
            return None
        folder = self.output / key
        archive = self.output / (key + ".zip")
        if folder.is_symlink() or archive.is_symlink() or not archive.is_file():
            return None
        try:
            metadata_path = folder / "kit.json"
            if metadata_path.is_symlink() or metadata_path.stat().st_size > 4_000_000:
                return None
            metadata = json.loads(metadata_path.read_text())
            settings = settings_from({"genre": metadata["genre"], "machine": metadata["machine"],
                                      "seed": metadata["seed"], "variations": metadata["variations"],
                                      "velocity_layers": metadata.get("velocity_layers", [127]),
                                      "round_robins": metadata.get("round_robins", 1),
                                      "strike_position": metadata.get("strike_position", .35),
                                      "hardness": metadata.get("hardness", .5),
                                      "diagnostics": bool(metadata.get("diagnostics"))})
            expected_key, expected_hash = cache_key(settings)
            if (key != expected_key or metadata.get("engine_sha256") != expected_hash
                    or metadata.get("engine_version") != synth.ENGINE_VERSION):
                return None
            samples = metadata["samples"]
            expected_count = 12 * settings["variations"] * len(settings["velocity_layers"]) * settings["round_robins"]
            if not isinstance(samples, list) or len(samples) != expected_count:
                return None
            files = {"kit.json": hashlib.sha256(metadata_path.read_bytes()).hexdigest(),
                     "preview_20s.wav": metadata["preview"]["sha256"]}
            for sample in samples:
                name = sample["file"]
                if not isinstance(name, str) or not VOICE_PATTERN.fullmatch(name) or name in files:
                    return None
                files[name] = sample["sha256"]
            diagnostics = metadata.get("diagnostics", [])
            if not isinstance(diagnostics, list) or len(diagnostics) > len(DIAGNOSTIC_FILES):
                return None
            for item in diagnostics:
                name = item["file"]
                if name not in DIAGNOSTIC_FILES or name in files:
                    return None
                files[name] = item["sha256"]
            if any((folder / name).is_symlink() or not (folder / name).is_file() for name in files):
                return None
            signature = tuple((name, (folder / name).stat().st_size,
                               (folder / name).stat().st_mtime_ns,
                               (folder / name).stat().st_ctime_ns) for name in sorted(files))
            astat = archive.stat()
            signature += (("kit.zip", astat.st_size, astat.st_mtime_ns, astat.st_ctime_ns),)
            with self.state_lock:
                cached = self.verified_results.get(key)
            if cached and cached[0] == signature:
                return cached[1]
            verified = synth.validate_kit(folder)
            if verified != metadata:
                return None
            with zipfile.ZipFile(archive) as packed:
                if len(packed.namelist()) != len(files) or set(packed.namelist()) != set(files):
                    return None
                for name, digest in files.items():
                    if hashlib.sha256(packed.read(name)).hexdigest() != digest:
                        return None
        except (OSError, ValueError, KeyError, TypeError, zipfile.BadZipFile, RuntimeError):
            return None
        prefix = "/download/" + key + "/"
        result = {
            "key": key, "genre": metadata["genre"], "machine": metadata["machine"],
            "seed": metadata["seed"], "variations": metadata["variations"],
            "velocity_layers": settings["velocity_layers"], "round_robins": settings["round_robins"],
            "strike_position": settings["strike_position"], "hardness": settings["hardness"],
            "sample_count": len(samples), "version": metadata.get("version", self.version),
            "release_label": getattr(synth, "RELEASE_LABEL", synth.ENGINE_VERSION),
            "preview_url": prefix + "preview_20s.wav", "zip_url": prefix + "kit.zip",
            "metadata_url": prefix + "kit.json", "zip_bytes": archive.stat().st_size,
            "samples": [{**sample, "url": prefix + sample["file"]} for sample in samples],
            "diagnostics": [{**item, "url": prefix + item["file"]} for item in diagnostics],
        }
        with self.state_lock:
            self.verified_results[key] = (signature, result)
            while len(self.verified_results) > 24:
                del self.verified_results[next(iter(self.verified_results))]
        return result

    def start_render(self, settings):
        settings = settings_from(settings)
        key, engine_hash = cache_key(settings)
        cached = self.result(key)
        if cached:
            return 200, {"status": "complete", "cached": True, "result": cached}
        with self.state_lock:
            if self.stopping:
                return 503, {"error": "The local creator is stopping."}
            if self.active_job:
                active = self.jobs[self.active_job]
                if active["key"] == key:
                    return 202, self.public_job(active)
                return 409, {"error": "A kit is already rendering. Wait for it to finish."}
            if (self.output / key).exists() or (self.output / (key + ".zip")).exists():
                return 409, {"error": "An incomplete export already occupies this cache name. Move that incomplete export before retrying; existing files were preserved."}
            job_id = uuid.uuid4().hex
            job = {"id": job_id, "key": key, "status": "rendering", "settings": settings,
                   "started": time.monotonic()}
            self.jobs[job_id] = job
            self.active_job = job_id
            # Job history is bounded; completed audio is retained in the chosen output directory.
            while len(self.jobs) > 24:
                oldest = next(iter(self.jobs))
                if oldest != self.active_job:
                    del self.jobs[oldest]
                else:
                    break
            threading.Thread(target=self.render, args=(job, engine_hash), daemon=True).start()
            return 202, self.public_job(job)

    @staticmethod
    def public_job(job):
        public = {key: value for key, value in job.items() if key != "started"}
        public["elapsed_seconds"] = round(time.monotonic() - job["started"], 1)
        return public

    def render(self, job, engine_hash):
        temporary = None
        try:
            temporary = Path(tempfile.mkdtemp(prefix=job["key"] + "-working-", dir=self.output))
            settings = job["settings"]
            command = [sys.executable, str(ENGINE), "--genre", settings["genre"],
                       "--machine", str(settings["machine"]), "--seed", str(settings["seed"]),
                       "--variations", str(settings["variations"]), "--output", str(temporary), "--zip"]
            command += ["--velocity-layers", ",".join(map(str, settings["velocity_layers"])),
                        "--round-robins", str(settings["round_robins"]),
                        "--strike-position", str(settings["strike_position"]),
                        "--hardness", str(settings["hardness"])]
            if settings["diagnostics"]:
                command.append("--diagnostics")
            with self.state_lock:
                if self.stopping:
                    raise RuntimeError("The local creator is stopping.")
                process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                           text=True, cwd=SCRIPT_DIR)
                self.active_process = process
            try:
                stdout, stderr = process.communicate(timeout=300)
            except subprocess.TimeoutExpired:
                process.kill()
                process.communicate()
                raise RuntimeError("Rendering exceeded five minutes. No existing files were changed.") from None
            if process.returncode:
                detail = (stderr or stdout).strip()[-1800:]
                raise RuntimeError(detail or "The synthesis engine could not finish this kit.")
            if synth.engine_fingerprint() != engine_hash:
                raise RuntimeError("The engine changed during rendering. Generate again with the updated version.")
            destination = self.output / job["key"]
            archive = temporary.with_suffix(".zip")
            if not archive.is_file() or not (temporary / "kit.json").is_file():
                raise RuntimeError("The engine did not produce both a complete kit and its ZIP.")
            # Never replace a folder or archive created by another process.
            if destination.exists() or destination.with_suffix(".zip").exists():
                raise RuntimeError("The output name was created by another process; its files were preserved.")
            temporary.rename(destination)
            archive.rename(destination.with_suffix(".zip"))
            result = self.result(job["key"])
            if not result:
                raise RuntimeError("Export verification failed. The generated files were preserved for inspection.")
            with self.state_lock:
                job.update(status="complete", result=result, cached=False)
        except Exception as exc:
            with self.state_lock:
                job.update(status="error", error=str(exc))
        finally:
            if temporary is not None:
                if temporary.is_dir():
                    shutil.rmtree(temporary)
                temporary.with_suffix(".zip").unlink(missing_ok=True)
            with self.state_lock:
                self.active_job = None
                self.active_process = None

    def stop_render(self):
        with self.state_lock:
            self.stopping = True
            if self.active_process and self.active_process.poll() is None:
                self.active_process.terminate()


class CreatorHandler(BaseHTTPRequestHandler):
    server_version = "RustyLocal/1"

    def log_message(self, fmt, *args):
        # Keep terminal output useful without recording render seeds or file query strings.
        if len(args) > 1 and str(args[1]).startswith(("4", "5")):
            super().log_message(fmt, *args)

    def valid_host(self):
        port = self.server.server_address[1]
        return self.headers.get("Host") in (f"127.0.0.1:{port}", f"localhost:{port}")  # DevSkim: ignore DS162092

    def json_response(self, value, status=200):
        payload = json.dumps(value, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(payload)

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        if not self.valid_host():
            return self.json_response({"error": "Use this creator through its localhost address."}, 403)  # DevSkim: ignore DS162092
        url = urlsplit(self.path)
        if url.path == "/":
            return self.send_file(PAGE, "text/html; charset=utf-8")
        if url.path == "/favicon.ico":
            self.send_response(204)
            self.send_header("Content-Length", "0")
            return self.end_headers()
        if url.path in ("/api/info", "/api/health"):
            return self.json_response({"app": "rusty-drum-kit-creator",
                                       "version": self.server.version, "engine_version": self.server.version,
                                       "engine_sha256": synth.engine_fingerprint(),
                                       "engine_sources": synth.engine_sources(),
                                       "release_label": getattr(synth, "RELEASE_LABEL", synth.ENGINE_VERSION),
                                       "output_directory": str(self.server.output),
                                       "genres": GENRES,
                                       "offline": True, "preview_seconds": 20, "preview_bpm": 120})
        if url.path == "/api/lookup":
            try:
                settings = query_settings(url.query)
                key, _ = cache_key(settings)
                result = self.server.result(key)
                return self.json_response({"status": "complete" if result else "missing", "result": result})
            except (ValueError, OSError) as exc:
                return self.json_response({"error": str(exc)}, 400)
        if url.path.startswith("/api/jobs/"):
            job_id = url.path.removeprefix("/api/jobs/")
            with self.server.state_lock:
                job = self.server.jobs.get(job_id)
                public = self.server.public_job(job) if job else None
            return self.json_response(public or {"error": "Render job not found."}, 200 if public else 404)
        if url.path.startswith("/download/"):
            parts = unquote(url.path).split("/")
            if len(parts) != 4:
                return self.json_response({"error": "File not found."}, 404)
            key, filename = parts[2:]
            result = self.server.result(key)
            if not result:
                return self.json_response({"error": "Kit not found."}, 404)
            if filename == "kit.zip":
                path = self.server.output / (key + ".zip")
                label = f"Rusty_{result['genre']}_m{result['machine']}_seed{result['seed']}.zip"
                return self.send_file(path, "application/zip", label)
            allowed = ({"kit.json", "preview_20s.wav"} | {s["file"] for s in result["samples"]}
                       | {item["file"] for item in result["diagnostics"]})
            if filename not in allowed:
                return self.json_response({"error": "File not found."}, 404)
            path = self.server.output / key / filename
            return self.send_file(path, CONTENT_TYPES.get(path.suffix, "application/octet-stream"))
        return self.json_response({"error": "Not found."}, 404)

    def do_POST(self):
        if not self.valid_host():
            return self.json_response({"error": "Use this creator through its localhost address."}, 403)  # DevSkim: ignore DS162092
        port = self.server.server_address[1]
        origin = self.headers.get("Origin")
        if origin and origin not in (f"http://127.0.0.1:{port}", f"http://localhost:{port}"):  # DevSkim: ignore DS162092
            return self.json_response({"error": "Cross-origin requests are not accepted."}, 403)
        if urlsplit(self.path).path != "/api/generate":
            return self.json_response({"error": "Not found."}, 404)
        if self.headers.get_content_type() != "application/json":
            return self.json_response({"error": "Use application/json for render settings."}, 415)
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 < length <= 2048:
                raise ValueError("The settings request is missing or too large.")
            settings = settings_from(json.loads(self.rfile.read(length)))
            status, response = self.server.start_render(settings)
            return self.json_response(response, status)
        except (ValueError, UnicodeError) as exc:
            return self.json_response({"error": str(exc)}, 400)
        except OSError as exc:
            return self.json_response({"error": f"The local output could not be opened: {exc}"}, 500)

    def send_file(self, path, content_type, download_name=None):
        try:
            size = path.stat().st_size
        except OSError:
            return self.json_response({"error": "File unavailable."}, 404)
        start, end, status = 0, size - 1, 200
        requested = self.headers.get("Range")
        if requested:
            match = re.fullmatch(r"bytes=(\d*)-(\d*)", requested)
            try:
                if not match or not any(match.groups()):
                    raise ValueError
                first, last = match.groups()
                if first:
                    start = int(first)
                    end = min(int(last), size - 1) if last else size - 1
                else:
                    count = int(last)
                    if count <= 0:
                        raise ValueError
                    start = max(0, size - count)
                if not 0 <= start <= end < size:
                    raise ValueError
                status = 206
            except ValueError:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{size}")
                self.send_header("Content-Length", "0")
                return self.end_headers()
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        if content_type.startswith("text/html"):
            self.send_header("Content-Security-Policy", "default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; media-src 'self'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'")
        if download_name:
            # result() already validates the manifest; keep header syntax out here too.
            safe_name = re.sub(r"[^A-Za-z0-9._-]", "_", download_name)
            self.send_header("Content-Disposition", f'attachment; filename="{safe_name}"')
        if status == 206:
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.end_headers()
        if self.command == "HEAD":
            return
        try:
            with path.open("rb") as file:
                file.seek(start)
                remaining = end - start + 1
                while remaining:
                    block = file.read(min(65536, remaining))
                    if not block:
                        break
                    self.wfile.write(block)
                    remaining -= len(block)
        except (BrokenPipeError, ConnectionResetError):
            pass


def main():
    parser = argparse.ArgumentParser(description="Open the offline Rusty drum kit creator in a browser.")
    parser.add_argument("--output", type=Path, required=True, help="Folder in which to keep generated kits.")
    parser.add_argument("--port", type=int, default=8783, help="Local HTTP port (default: 8783).")
    parser.add_argument("--open", action="store_true", help="Open the local page in the default browser.")
    args = parser.parse_args()
    if not 0 <= args.port <= 65535:
        parser.error("--port must be between 0 and 65535.")
    if not ENGINE.is_file() or not PAGE.is_file():
        parser.error("The bundled synthesis engine or browser page is missing.")
    server = CreatorServer(("127.0.0.1", args.port), args.output)  # DevSkim: ignore DS162092
    address = f"http://127.0.0.1:{server.server_address[1]}"  # DevSkim: ignore DS162092
    print(f"Rusty drum kit creator {server.version}: {address}", flush=True)
    print(f"Generated kits: {server.output}", flush=True)
    if args.open:
        threading.Timer(0.35, lambda: webbrowser.open(address)).start()
    try:
        server.serve_forever(poll_interval=0.25)
    except KeyboardInterrupt:
        pass
    finally:
        server.stop_render()
        server.server_close()


if __name__ == "__main__":
    main()

