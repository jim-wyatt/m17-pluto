# Programs on the Pluto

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
`uri = "local:"`.

```sh
device/install-hotspot.sh hotspot.toml
```

Run it again to update the program or the configuration. The program is stored
compressed and unpacked into memory at every start, and started again if it ends. If `--check` refuses the configuration, it is not started, and the log
says `not started:` with the reason. That includes an enabled transmitter on a
frequency that is not one of the allowed channels, even to receive only.

It only receives. To let it transmit, install the watchdog below, set
`enabled = true` under `[transmit]`, and add ` --transmit` to the end of the
hotspot's line in `/mnt/jffs2/autorun.sh`. It then transmits after every power-up,
so have a dummy load, or a filter and an antenna, on the transmit port first.

The hotspot keeps the radio busy. On the Pluto:

```sh
sh /mnt/jffs2/hotspot.sh stop       # until the next start or power-up
sh /mnt/jffs2/hotspot.sh start      # receive only, unless --transmit is added
sh /mnt/jffs2/hotspot.sh status
grep hotspot: /var/log/messages     # what it did, since power-up
```

To remove it, stop it, delete its line in `/mnt/jffs2/autorun.sh`, and delete
`hotspot.sh`, `hotspot.toml` and `hotspot.xz` beside it.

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
as they are. Update the watchdog together with the hotspot: with an older one, the
hotspot does not transmit, and says so.

To remove the watchdog, delete its line there and the script, and reboot.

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
