# Memory card for a PlutoSky R1

`make-card.py` makes the files of a microSD card that starts the board with our
[transmit watchdog](../README.md#transmit-watchdog) and hotspot. The board's own flash is
not changed: without the card, it is as it was.

**Not tried on a board yet.** The maker's kernel and programs have started from this card
in an emulator, which has no radio and does not run the boot loader. What comes next is
in the [roadmap](../../ROADMAP.md#plutosky-r1-stage-14).

## Make it

1. Download `PlutoSky-7020_SD-card-firmware_v0.38.zip` from the
   [maker's releases](https://github.com/OpenSourceSDRLab/PlutoSky-R1/releases/tag/v1.0).
   The script checks that it is the right one.
2. Build the hotspot for the board, as in
   [Run it on the Pluto](../../README.md#run-it-on-the-pluto), and set `uri = "local:"` in
   `hotspot.toml`.
3. Make the files. The key is the public half of the SSH key that may log in:

   ```sh
   device/r1/make-card.py PlutoSky-7020_SD-card-firmware_v0.38.zip ~/.ssh/id_ed25519.pub hotspot.toml card
   ```

   It prints a password. You need it only on the DEBUG socket, and it is not shown again.
4. Copy what is in the folder `card`, not the folder itself, to an empty card with FAT32.
   Check the copy, in the card's folder: `md5sum -c sums`. The folder holds the settings of
   your hotspot, so delete it when the card works.

## Start it

**Put a 50 ohm load on both transmit ports first.** A Pluto switches its transmitter on
when it starts, and this board has the same software. The watchdog switches it off a few
seconds later.

1. Set the boot switch to the SD card, and put the card in.
2. Connect the network socket to your router, and power the board from its DEBUG socket.
   Leave the other USB socket empty: it has the Pluto's address.
3. Find its address in the router's list. On many networks the name `m17-r1.local` works
   too. Then:

   ```sh
   ssh root@ADDRESS 'sh /mnt/jffs2/hotspot.sh status'
   ```

At the first start it makes its SSH identity and keeps it on the card. If `ssh` later says
that the identity has changed, the board has probably not found its card.

If there is no address, use the DEBUG socket: a serial port with 115200 baud, user `root`
and the password from above.

## What is different from the maker's card

| Theirs | Ours |
|---|---|
| Password `analog`, over the network too | Only your SSH key gets in over the network |
| `iiod` lets everybody on the network use the radio | It is stopped before the network starts. `iiod = 1` in `settings.txt` on the card keeps it, for example for a bench test on a cable of its own |
| A web server | None |
| Settings, SSH identity and start-up script in the board's flash | On the card, in `settings.txt`, `etc` and `autorun.sh` |
| `update_from_github.sh`, `update.sh`, `update_frm.sh`, `fw_setenv` and `device_format_jffs2` write to the flash. The first one fetches the firmware of the ADALM-Pluto, which can leave this board unable to start | They refuse |
| Nothing looks after the transmitter | The watchdog starts first, also if the card cannot be read later on |

The card is at `/mnt/jffs2`, where a Pluto has its flash. So everything in
[Programs on the Pluto](../README.md) works here too, with the address of the board:

```sh
device/install-watchdog.sh root@ADDRESS
device/install-hotspot.sh hotspot.toml root@ADDRESS
```

`install-watchdog.sh` updates the watchdog on the card. A second one is part of the system
and is as old as the card. Two do no harm.

A board whose fixed address is in `settings.txt` has no way to the Internet, because the
maker's scripts set no gateway. For a reflector, let the router give the address.

## Try a card without a board

`try-card.sh` makes a card and starts it in an emulator:

```sh
sudo apt install qemu-system-arm device-tree-compiler mtools
device/r1/try-card.sh PlutoSky-7020_SD-card-firmware_v0.38.zip
```

It takes a minute and prints 16 lines `ok`: the start, the hotspot, what listens on the
network, who gets in, the two install scripts, a restart, a power cut, and a board without
its card. It cannot show the boot loader, the radio, the speed or the watchdog switching a
transmitter off.
