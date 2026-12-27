# Transmit watchdog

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
