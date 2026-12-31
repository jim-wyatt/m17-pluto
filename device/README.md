# Programs on the Pluto

Run the commands for the computer in the top folder of the unpacked armv7 archive of
a release, or of the source tree: the scripts are in `device/` in both. The x86_64
archive has this file too, but of the scripts only those of the watchdog. To install
the hotspot, take the armv7 archive.

## Before the first install

The Pluto makes a new SSH identity at every power-up, unless it is kept. The
watchdog install ends in a reboot, after which `ssh` would refuse to connect. So
run this once, on the computer:

```sh
ssh root@192.168.2.1 'device_persistent_keys && chmod 600 /mnt/jffs2/etc/dropbear/*'
```

## Hotspot

`install-hotspot.sh` puts the hotspot into the Pluto's permanent storage, so that
it starts at power-up. Build it first, see
[Run it on the Pluto](../README.md#run-it-on-the-pluto), unless you unpacked the
armv7 archive of a release, which has it already. In the configuration, set
`uri = "local:"`. Not `"sx1255:"`, which is for another radio: the hotspot then leaves the
Pluto alone, and does not switch off the transmitter that it turns on at every boot. Only the
[watchdog below](#transmit-watchdog) does that then, if it is installed.

```sh
device/install-hotspot.sh hotspot.toml
```

The program is stored compressed and unpacked into memory at every start, and started
again if it ends.

Before the script changes anything on the Pluto, the new program checks your settings
there, as `--check` does. If it refuses them, the script says why and stops, and what
was installed before stays. The same check runs at every start: if it fails, the hotspot
is not started, and the log says `not started:` with the reason. That includes an enabled
transmitter on a frequency that is not one of the allowed channels, even to receive only.

It only receives. To let it transmit, install the watchdog below, set
`enabled = true` under `[transmit]`, and add ` --transmit` to the end of the
hotspot's line in `/mnt/jffs2/autorun.sh`. It then transmits after every power-up,
so have a dummy load on the transmit port first.

The hotspot keeps the radio busy. On the Pluto:

```sh
sh /mnt/jffs2/hotspot.sh stop       # until the next start or power-up
sh /mnt/jffs2/hotspot.sh start      # receive only, unless --transmit is added
sh /mnt/jffs2/hotspot.sh status
grep hotspot: /var/log/messages     # what it did, since power-up
```

If the hotspot ends by itself, it is started again after 10 s, or with `--transmit` after 5
minutes. That is also so if it could not start to transmit, for example as the watchdog did
not run: the log says why. Meanwhile `status` says `not running` and `start` says `already
running`. `stop` and then `start` try again at once.

## Update

The hotspot is these files in `/mnt/jffs2` on the Pluto:

| File | What `install-hotspot.sh` does with it |
|---|---|
| `hotspot.xz`, `hotspot.sh` | Replaces them |
| `hotspot.toml` | Replaces it with the file you give it |
| `autorun.sh` | Adds the line that starts the hotspot, if there is none. A line that is there stays, with its `--transmit` |
| `tx-watchdog.sh` | Leaves it: `install-watchdog.sh` installs it |

First save the settings and the start lines from the Pluto. The settings may hold the
password of the status page, so keep the copy to yourself. Keep the archive that you
installed from, too.

```sh
ssh root@192.168.2.1 'cat /mnt/jffs2/hotspot.toml' >hotspot.toml.backup
ssh root@192.168.2.1 'cat /mnt/jffs2/autorun.sh' >autorun.sh.backup
```

Then unpack the new version, read its `CHANGELOG.md`, copy `hotspot.toml.backup` into its
folder as `hotspot.toml`, and there:

1. If you use the [watchdog](#transmit-watchdog), run `device/install-watchdog.sh`. It
   restarts the Pluto, so wait until `ssh` answers again. It goes first: the watchdog must
   be as new as the hotspot, or the hotspot does not transmit.
2. Run `device/install-hotspot.sh hotspot.toml`.

The script stops the old hotspot, which switches the transmitter off, and only then
copies the new one, as there is no room for two. If the copy fails, it puts the old one
back. Until the new one starts, nothing is
received or relayed. If this is interrupted, for example by a pulled cable, there may be
no hotspot on the Pluto: run the script again. A line with `--transmit` stays, so the new
hotspot can transmit as soon as it starts.

If the settings are refused, change them as the message says and run the script again.
[Settings and versions](../docs/configuration.md#settings-and-versions) says why this can
happen.

## Go back to an older version

Do the same as for an update, from the folder of the older version: its watchdog first,
then its hotspot, with the settings that you saved when you used it. An older program refuses
settings that it does not know.

## Remove it

The hotspot, its line in `autorun.sh` and its settings:

```sh
ssh root@192.168.2.1 'sh /mnt/jffs2/hotspot.sh stop
    sed -i "/^sh \/mnt\/jffs2\/hotspot.sh start/d" /mnt/jffs2/autorun.sh
    rm -f /mnt/jffs2/hotspot.sh /mnt/jffs2/hotspot.toml /mnt/jffs2/hotspot.xz'
```

The watchdog, if you installed it. This restarts the Pluto, which then turns its
transmitter on at every boot again, as it did before:

```sh
ssh root@192.168.2.1 'sed -i "/tx-watchdog\.sh/d" /mnt/jffs2/autorun.sh
    rm -f /mnt/jffs2/tx-watchdog.sh
    reboot'
```

The kept SSH identity and the line under [Optional settings](#optional-settings) stay.

## Web page on the Pluto

The [status page](../README.md#status-page) is off unless `hotspot.toml` has a
`[web]` section. After editing it, run `install-hotspot.sh` again. That restarts
the hotspot, which transmits at once if its line in `autorun.sh` has
`--transmit`. There are two ways to reach the page.

Directly over the USB cable, with a password of 12 characters or more:

```toml
[web]
listen = "192.168.2.1:8017"
password = "choose your own, 12 or more"
```

Then open <http://192.168.2.1:8017/> and give the user name `m17`.

Or on the Pluto's loopback address only, through ssh, with no password for the page.
This also works where the browser never asks for one, as on some computers that a
company manages:

```toml
[web]
listen = "127.0.0.1:8017"
```

```sh
ssh -L 8017:127.0.0.1:8017 root@192.168.2.1
```

While that is connected, open <http://127.0.0.1:8017/>.

The page is served only under the address it listens on, or a loopback name for a
loopback address. List any other name you type in the browser in `hosts`. With
`listen = "0.0.0.0:8017"`, list every name and address, with a password.

## Transmit watchdog

`tx-watchdog.sh` runs on the Pluto and switches its transmitter off when the
hotspot can no longer do so: when it was killed, or the USB cable is out. It also
switches off the transmitter that the Pluto turns on at every boot. The hotspot
does not transmit unless the watchdog works. It tests that when it starts and after
every transmission: it sets the largest attenuation, stops sending samples, and
waits up to 2 s for the watchdog to switch the transmitter off. It also tests it
when the Pluto was away and is back.

The watchdog counts each time in a setting of the Pluto that does nothing else: the
phase of a test tone that is off (`out_altvoltage3_TX1_Q_F2_phase`). So another
program that switches the transmitter off does not pass for it. Every hotspot does
that when it connects, and so cuts another one's transmissions. If one is installed on
the Pluto, stop it before you run another one from the PC:
`sh /mnt/jffs2/hotspot.sh stop`.

It stops a transmission when no samples have arrived for half a second, or after
185 s. That also applies to other programs that transmit with this Pluto.

After the USB link was lost, the Pluto holds on to the connections of before, and
nobody can transmit until it gives them up. The watchdog shortens that from about 15
minutes to half a minute (`tcp_retries2`). It applies to all connections to the
Pluto, until it restarts.

The Pluto runs `/mnt/jffs2/autorun.sh` at every start. See first whether there is
one already, and what is in it (the usual password is `analog`):

```sh
ssh root@192.168.2.1 'cat /mnt/jffs2/autorun.sh'
```

Then install the watchdog, so that it starts with the Pluto. This restarts the
Pluto:

```sh
device/install-watchdog.sh
```

It adds this line to that file, which also starts the watchdog again if it ends:

```sh
while :; do /mnt/jffs2/tx-watchdog.sh; sleep 1; done </dev/null >/dev/null 2>&1 &
```

Run it again to update. If the watchdog was installed before there was this script,
its line in the file is replaced, so there is nothing to edit. All other lines stay
as they are. [Update](#update) the watchdog together with the hotspot: with an older
one, the hotspot does not transmit, and says so.

When it had to step in is in the Pluto's log: `grep tx-watchdog /var/log/messages`.
Usually there is one such line from the start of the Pluto. The tests after each
transmission leave none.

[bench](bench/README.md) has a script that checks, on a real Pluto, that the
transmitter always stops. It transmits.

## Optional settings

The Pluto also shows up as a small USB drive. Windows may ask to encrypt that at
every power-up, if it requires BitLocker on removable drives. To leave the drive
empty, make this the first line of `/mnt/jffs2/autorun.sh`:

```sh
/etc/init.d/S45msd stop >/dev/null; echo > /sys/kernel/config/usb_gadget/composite_gadget/functions/mass_storage.0/lun.0/file
```

Firmware can then be updated over SSH only, with `update_frm.sh`. Without the
line, the drive is back after the next power-up.
