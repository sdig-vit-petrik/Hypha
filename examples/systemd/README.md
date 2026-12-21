# systemd units

Example units that start hypha nodes at boot, restart a node that failed, and stop them
together. Copy them and change the names and paths. They replace `hypha launch` on a target
that has no terminal.

| File | What it is |
|---|---|
| `hypha.target` | The group: starting or stopping it starts or stops every node. |
| `hypha-node.service` | One application node, here `scan_cycle`. Copy it once per node. |
| `hypha-gateway.service` | The UDP fieldbus gateway. |
| `hypha.env` | The domain, read by every service. |

## Install

```sh
sudo useradd --system --no-create-home hypha
sudo install -d /etc/hypha
sudo install -m 644 hypha.env control.toml gateway.toml /etc/hypha/
sudo install -m 644 hypha.target hypha-node.service hypha-gateway.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now hypha.target hypha-node.service hypha-gateway.service
```

`control.toml` is `examples/scan_cycle/config/control.toml` without its `[log.sink.main]` table: the
service user may not write a log file under `/etc`, and the journal keeps the console log.
`gateway.toml` is one of the manifests of `examples/gateway/`. Check a changed unit with `systemd-analyze verify <file>`. Read the log of a
node with `journalctl -u hypha-node`.

The services need no order between them: a node may start before its publishers.

## Rules

- All nodes of a domain run as one system user. hypha refuses a domain directory of another user.
  At logout, logind deletes the files an ordinary user has in `/dev/shm`, and with them the bus. It
  leaves those of a system user (`RemoveIPC=` in `logind.conf`).
- Do not use `DynamicUser=yes`: each service would get its own user, and systemd would delete the
  files of that user in `/dev/shm` when the service stops.
- Run the tools as the same user and in the same domain:
  `sudo -u hypha env HYPHA_DOMAIN=vehicle hypha top`.
- Do not set `WatchdogSec=` for a node that does not serve it. hypha sends no keep-alive to systemd,
  so systemd would kill a healthy node. An application may send `WATCHDOG=1` from its own step.
- systemd sees a node that exits, not one that hangs. The watchdog of AoU-01 in the
  [safety manual](../../docs/safety-manual.md) is still needed.
- After a change of the hypha version, stop `hypha.target` and reset the domain with `hypha clean`
  before the next start (AoU-19).

The exit codes are in [docs/tools/running.md](../../docs/tools/running.md).
