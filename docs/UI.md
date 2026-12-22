# UI rules

A CCTV operator console, not a marketing page. Korean UI.

- **Dense.** Whole viewport, no page scroll on desktop; panes scroll inside. Base text 12-13px, table rows 24-28px, gaps 1-8px. Panes divided by 1px lines, not floating cards with margins. No hero areas, big rounded corners, gradients or empty decoration.
- **Dark control-room look**, neutral near-black; colour only for meaning: recording/alarm red, registered green, unregistered amber, selection blue. Tabular monospaced digits for every time and number.
- **No native-looking controls.** Own Button, Checkbox, Radio, Select, DateTime picker, Slider, Modal, Menu, Toast. Real accessibility stays: roles, labels, focus ring, full keyboard use, Esc.
- **Modals** for password entry (login, setup, change, re-auth), registration, merge, confirmation of deletion. Never `alert`/`confirm`/`prompt`.
- Live view: video with canvas overlay of person/face boxes, name and similarity, door area, REC lamp, live clock. Newest passages beside it with face thumbnails.
- Say what is wrong plainly: camera offline, no signal, disk low, connection lost with retry.
- Works down to phone width by stacking panes.
