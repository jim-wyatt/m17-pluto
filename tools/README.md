# Helper scripts

What the maintainer uses around this repository. **They are rough**: they expect one
computer with its folders, and nobody else has tried them. Nothing in the hotspot, its
checks or a release needs them.

| Script | What it does |
|---|---|
| `pluto-ssh.sh HOST COMMAND` | Runs a command on the Pluto without asking for the password |
| `page-tunnel.sh` | Shows the Pluto's status page on <http://127.0.0.1:8017/> while it runs |
| `local-reflector.sh` | Links the Pluto to a simulated reflector on this computer while it runs. Nothing goes to the internet |
| `open-pr.sh NAME TEXT` | Commits a worktree, looks for private words, pushes it and opens a pull request |
| `merge-pr.sh PR WORKTREE` | Merges a pull request, but only if every check is green |
| `pr-times.sh BRANCH` | How long each check on GitHub took |
| `program-size.sh WORKTREE` | The size of the Pluto's programs, plain and compressed |
| `break-sx1255.py WORKTREE` | Breaks the SX1255 code in 501 ways, and says whether the tests notice |
| `r1-emulator/` | Starts the PlutoSky R1's own Linux in QEMU |
| `pi-emulator/` | Starts Raspberry Pi's Linux with the SX1255 board's overlay in QEMU |

They read this from `~/.config/m17-pluto`, which is not part of the repository:

- `known_hosts`: the Pluto's ssh key;
- `ask.sh`: prints the Pluto's password, for ssh;
- `private-words`: patterns, one per line, that must not get into a commit;
- `notes/pr-NAME.md`: the text of a pull request, for `open-pr.sh`.

`M17_SCRATCH` is a folder for builds and downloads, `~/.cache/m17-scratch` if not set.
