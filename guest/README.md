# The guest program

`wr-connect-guest.exe` lies beside the client and lets a guest reach a host without Tailscale installed. It joins the host's tailnet as one more device and passes UDP between `127.0.0.1` and the host's port, and nothing else.

## How the client talks with it

One JSON object per line. On stdin first:

```json
{"folder":"C:\\...\\guest","host":"100.64.0.1","port":47850,"auth_key":"tskey-auth-..."}
```

`auth_key` is only needed for the first join, or after `key` or `removed`. Then `{"client":50000}` for each new connection: the only local UDP port that is listened and sent to. The program ends when stdin ends.

`folder` holds `tailscaled.state`, which is the membership, and for a short time `tailscaled.state.old`: the old membership while a new key is tried. It comes back if the key does not work. Uninstalling must delete both, so the whole folder.

On stdout: `{"state":"joining"}`, then `{"state":"ready","port":50001}` once the host has answered, or `{"state":"failed","why":"..."}` and the end, which can also come after `ready`. `{"route":"direct"}` or `{"route":"relayed"}` comes on each change.

| `why` | Meaning |
| --- | --- |
| `input` | A line on stdin was refused. |
| `key` | The key was used, has expired or was withdrawn, or none was given for a first join. |
| `removed` | The device is no longer a member: the owner removed it, or its time is over. A new key is needed. |
| `approval` | The owner must approve the device in Tailscale's console. |
| `network` | Tailscale's servers cannot be reached. |
| `host` | The host is off, or the access rules hide it. |
| `time` | Tailscale answered, but joining took too long. |
| `internal` | Anything else. |

An end without `failed` counts as `internal`.

## Building

`powershell -ExecutionPolicy Bypass -File guest\build.ps1` puts the program and `licenses.txt` in `third_party\guest`. Add `-Test` for the tests and `-Offline` to download nothing. Plain `go build` is refused, because the script leaves out parts of Tailscale.
