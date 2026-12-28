# Programs on the Pluto

## Hotspot

`install-hotspot.sh` puts the hotspot into the Pluto's permanent storage, so that
it starts at power-up. Build it first, see "Build for the boards" in the main
README. In the configuration, set `uri = "local:"`.

```sh
device/install-hotspot.sh hotspot.toml
```

Run it again to update the program or the configuration. The programs are stored
compressed and unpacked into memory at every start. The hotspot is started again
if it ends, unless the configuration is wrong.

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
`hotspot.sh`, `hotspot.toml`, `hotspot.xz` and `m17-tunnel.xz` beside it.

## Transmit watchdog

`tx-watchdog.sh` runs on the Pluto and switches its transmitter off when the
hotspot can no longer do so: when it was killed, or the USB cable is out. It also
switches off the transmitter that the Pluto turns on at every boot. The hotspot
does not transmit unless the watchdog is running, and tests that at every start.

It stops a transmission when no samples have arrived for half a second, or after
185 s. That also applies to other programs that transmit with this Pluto.

Install it, so that it starts with the Pluto (the usual password is `analog`):

```sh
ssh root@192.168.2.1 'cat > /mnt/jffs2/tx-watchdog.sh' < device/tx-watchdog.sh
ssh root@192.168.2.1 'chmod +x /mnt/jffs2/tx-watchdog.sh &&
  echo "/mnt/jffs2/tx-watchdog.sh </dev/null >/dev/null 2>&1 &" >> /mnt/jffs2/autorun.sh &&
  reboot'
```

If `/mnt/jffs2/autorun.sh` exists already, look at it first. To remove the
watchdog, delete its line there and the script, and reboot.

What it did is in the Pluto's log: `grep tx-watchdog /var/log/messages`.

## Optional settings

To keep the Pluto's SSH identity, which it otherwise makes anew at every power-up,
run this on it once:

```sh
device_persistent_keys && chmod 600 /mnt/jffs2/etc/dropbear/*
```

The Pluto also shows up as a small USB drive. Windows may ask to encrypt that at
every power-up, if it requires BitLocker on removable drives. To leave the drive
empty, make this the first line of `/mnt/jffs2/autorun.sh`:

```sh
/etc/init.d/S45msd stop >/dev/null; echo > /sys/kernel/config/usb_gadget/composite_gadget/functions/mass_storage.0/lun.0/file
```

Firmware can then be updated over SSH only, with `update_frm.sh`. Without the
line, the drive is back after the next power-up.
