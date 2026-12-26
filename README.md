# AES Companion

AES Oxide builds this Rust library and its phone page into the desktop executable. Keep the AESCompanion and AES_Rustified directories next to one another and build AES as usual. The phone needs a browser with WebRTC and H.264 playback.

## Play over a trusted local network

1. Open the cast icon in the AES title bar. Connect the phone to the same private network as the PC.
2. Scan the QR code with the phone camera. Check the device request in AES and choose **Allow**. The code is single-use and expires after two minutes.
3. Choose a game on the phone and tap **Play on phone**, or tap **Play on PC** to use the phone as a remote. Turn the phone sideways for the full touch controller. Double-tap a stick for L3 or R3.
4. After the address settles, bookmark it or use **Add to Home Screen**. If an old shortcut still has a generic icon, pin the new page before removing that shortcut. Reopen it in the same browser on the same local network to reconnect, including after restarting AES. Keep the tab open while AES restarts. It retries the connection automatically and remembers whether you started playback in that tab. If your browser blocks sound after a reload, tap **Enable phone sound**. If you switch apps, the phone tries to reconnect when you return.

Tap **Connected** to find **Disconnect**. This ends the stream and keeps the pairing. **Forget phone** in AES removes access for that device. On the phone, disconnect first and choose **Forget this PC**. Use **Pair another** to add another device. Only one phone streams at a time.

AES hosts the page on local TCP port 47111 while devices are paired or an invitation is open. The page server starts before the graphics device and runs separately from WebRTC. The cast panel shows the numeric URL when a saved phone is disconnected. Open that URL in the paired browser. If the phone can reach the same AES instance at the computer’s .local name, it moves there automatically using a one-time transfer ticket. Bookmark the final address so changes to the PC’s IP address won’t break the link. Phones without local name resolution keep using the numeric address. A DHCP reservation can keep that address stable. Switching browsers, using private browsing or clearing browser data can require another scan. AES stores device names and credential hashes in Settings/RemotePhones.json in the AES data folder.

The desktop serves the pairing page and signaling over local HTTP. Use a trusted network and keep the code private. The media and controller use WebRTC with local ICE candidates. There is no public relay. Guest network isolation, VPN routing or a firewall can prevent pairing.

The phone icon uses the AES Oxide title-bar ribbon. Its vector source is in `web/icon.svg`. The server embeds the 180 px Apple touch icon, a 192 px PNG and the 512 px maskable icon at build time.

## On the phone

- **Games** shows the emulator library. Swipe the featured game or open a system, recent games or search. The star updates AES Favorites. A game needs a configured, working embedded core to stream. Use the menu during play to browse, switch to **PC remote** or close the game.
- **Audio** uses the PC's AES library, player and EQ. Open an album to see its tracks. **Songs** returns to the selected album. Search covers the entire library. Use the waveform to seek. Shuffle is session-only. Close a running game before starting music.
- **PC remote** sends directions, OK and Back to AES. Use it while looking at the PC. **Switch to phone** resumes the game stream.
- **Connected**, the in-game speaker, **Game menu → Audio output** and **Audio** all expose the same output controls. Choose **PC only** when using the phone to control music on the PC. The volume sliders control AES playback, independent of the system volume on either device.

## Options in the cast panel

- **Audio output** cycles through **Both** (default), **PC only** and **Phone only**. Changes sync to the phone. Phone only silences the PC while the phone reports active, unmuted playback. Leave a working PC audio output selected. When disconnected, playback returns to the PC.
- **Minimize to tray** starts off on Windows. Enable it and minimize AES before or during play. From a paired phone, launch, switch or close embedded games while the window stays hidden. Disconnecting leaves AES in the tray. Click the AES notification icon to restore the window. Keep the PC awake.
- **Accent** defaults to Auto and follows AES. Choosing a swatch sets a shared accent. Choose Auto to restore dynamic colors.

## Data path

The paired phone requests library metadata and cover thumbnails over local HTTP using the saved pairing. Only items in the AES catalog can be requested. The phone renders the library locally. A reliable WebRTC data channel carries commands, separate from the low-latency controller. AES publishes the active view, game, player position, spectrum, waveform, output and accent to the phone. The audio player supplies stereo samples after EQ and before the PC volume control.

AES passes its game presentation texture or the PSX display crop directly to a GPU scaler. The scaler writes planar video to a bounded readback ring. A separate encoder uses Windows Media Foundation when available and OpenH264 otherwise. The stream adapts resolution and bitrate using readback and encoder delays, queue pressure and receiver feedback. Sustained congestion steps quality down, with a 360p floor. Twelve good one-second windows allow a step back up. 3DS streams take the composed LCD frame directly from the display worker, bypassing desktop redraws and an extra GPU readback. The 3DS stream uses 960p, 720p, 480p and 360p targets, subject to aspect ratio. Auto limits the internal scale to fit the stream while connected. Manual settings stay unchanged. The pending frame slot keeps the newest picture, and WebRTC can send the previous picture while the encoder works. During streaming, the AES session log reports the encoder, picture dimensions, input and sent frames per second, and average preparation and encoding time every five seconds. On Windows, the hardware encoder thread runs at above-normal priority. The software fallback uses up to three threads. Late frames can be dropped. Opus carries stereo audio in 10 ms packets. The phone sends touch state immediately and repeats it while connected. Stale input expires.

Tray mode transfers the session and graphics resources to a dedicated worker so frame delivery and input polling can continue independently of desktop redraws. The phone shows the received resolution and decoded frame rate when the browser supplies those statistics. The stream excludes AES menus, desktop windows and external emulator processes.

## License

Copyright (c) 2026 Joel Fung

AES Companion is licensed under the [MIT License](LICENSE).
