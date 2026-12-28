# Troubleshooting

## `watcher is off` in `NEEDS YOU`

Agents only answer chat messages while `bobs watch` is running.

- With systemd: `bobs service on` (starts now and on login). Check logs with `journalctl --user -u bobs-watch`.
- Without systemd: run `bobs watch` in another terminal or session.

## `~/bobs already exists, isn't empty, and isn't a bobs folder`

`bobs` refuses to write into a non-empty folder that doesn't contain its marker header in `watcher_prompt.md`. Move that folder aside or set `BOBS_HOME` to a different directory.

## `install.sh` refuses to run because `bobs.service` or `bobs daemon` is active

An earlier `0.1.0` setup is still running. Stop it first (your existing projects and chats stay intact):

```sh
bobs service off
bobs shutdown
```

Then run `./install.sh` again, or test this branch separately with `BOBS_HOME=/tmp/bobs-try ./target/release/bobs`.

## `settings.json` has a typo

A broken `settings.json` never prevents the board from opening (it falls back to an empty team). Run `bobs doctor` to see the exact error message.

## An agent isn't found or fails to start

Run `bobs doctor`. Harnesses not used by any card are listed as optional. If a harness is installed outside `PATH` (`~/.local/bin`, `/usr/local/bin`, `/usr/bin`), set `<NAME>_BIN=/full/path` (for example `HERMES_BIN` or `AGY_BIN`) or pass the full path in `command`.

## `model server OFF`

Check that `model_server` in `settings.json` points to the right host and port (with or without `/v1`) and that the server is running. `bobs` tries `/api/v0/models` (LM Studio) and falls back to `/v1/models` (vLLM, Ollama, llama.cpp, etc.).

## No GPU stats shown

- **NVIDIA:** requires `nvidia-smi` in `PATH` and `/proc/driver/nvidia`.
- **AMD / Intel:** reads `/sys/class/drm/card*/device/`. Intel's first reading waits one refresh cycle to calculate idle residency.

## Weather says `unavailable` or doesn't appear

Weather is off by default. Set `"weather": "London"` (or another city/postal code) in `settings.json` to enable it. `curl` is required. Units are Celsius unless your locale contains `_US`.

## `bobs service on` fails

`bobs service` requires `systemctl --user`. On Linux setups without systemd user services, run `bobs watch` manually.
