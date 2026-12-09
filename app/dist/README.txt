Borderless - one mouse and keyboard for several computers, plus file transfer
================================================================================

Programs
  windows/Borderless.exe   - for Windows 10 and 11 (just double-click it)
  ubuntu/borderless        - for Ubuntu (double-click, or run ./borderless)

Put the same version of the app on every computer you want to join together.

1. On the computer whose mouse and keyboard you want to use, choose "Server", press Start.
   Note the IP address shown in the window.
2. On each other computer, choose "Client". Leave "Auto config" ticked (it finds the
   server on the same network) or untick it and type the server's IP address. Press Start.
3. The first time two computers meet, BOTH show a six-digit pairing code. Check the codes
   are the same, then click "Codes match, allow" on both. If they differ, click Decline.
   After that they recognise each other automatically.
4. Back on the server, press "Configure Server..." and drag the screens so they match
   where the computers sit on your desk.
5. Move the mouse off the edge of the screen and it appears on the next computer.
   Copied text follows you.

Sending files
  Choose the computer under "Send to", then press "Send files..." / "Send folder...",
  or drop files onto the window. Received files go to Downloads/Borderless (change
  this in Edit > Settings). Files only come from computers you have paired with.

Running in the background and at start-up
  * Closing the window keeps Borderless running. Bring it back from its icon by the
    clock, or simply open Borderless again. To stop it completely use File > Quit
    (or Quit in the icon's menu). You can turn this off in Edit > Settings.
  * Running in the background shows no window and nothing in the dock or taskbar.
    The icon by the clock can be hidden too: untick "Show an icon by the clock" in
    Edit > Settings.
  * Tick "Start Borderless when I log in to this computer" in Edit > Settings. From then
    on it starts hidden, with sharing on, every time you log in.
  * Ubuntu: the icon by the clock needs the "Ubuntu AppIndicators" extension (on by
    default in standard Ubuntu). Without it, open Borderless from the app menu instead.
    To have it ready right after power-on, turn on automatic login in
    Settings > Users.

Security
  * Everything sent between the computers (keys, mouse, clipboard, files) is encrypted.
  * Only computers you approved with matching pairing codes can connect. See or remove
    them under Edit > Settings > Paired computers ("Forget").

Good to know
  * The app uses network port 24820 (not 24800), so it can run next to Barrier.
    If you change the port, change it on every computer.
  * Ubuntu: works in both the normal (Wayland) session and "Ubuntu on Xorg".
    On Wayland it needs GNOME 46 or newer (Ubuntu 24.04+) or KDE Plasma 6.1+, and it
    uses the desktop's own permission prompts:
      - As a client, Ubuntu asks once to allow remote control. The answer is remembered.
      - As a server, the desktop may ask to allow input capture when you press Start.
    The mouse only crosses to another computer at an edge where one is placed and
    connected. To force the old X11 method, start it with BORDERLESS_INPUT=x11.
  * Windows: allow the app when the firewall asks, the first time you press Start.
    Windows does not let it control windows that run "as administrator" unless
    Borderless itself is started as administrator.
  * All computers need this same app, at this version; older copies and other sharing
    programs can't connect.
