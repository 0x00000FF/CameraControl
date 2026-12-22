# UI rules

A CCTV operator console, not a marketing page. Korean UI.

- **Dense.** Whole viewport, no page scroll on desktop; panes scroll inside. Base text 12-13px, table rows 24-28px, gaps 1-8px. Panes divided by 1px lines, not floating cards with margins. No hero areas, big rounded corners, gradients or empty decoration.
- **Dark control-room look**, neutral near-black; colour only for meaning: recording/alarm red, registered green, unregistered amber, selection blue. Tabular monospaced digits for every time and number.
- **No native-looking controls.** Own Button, Checkbox, Radio, Select, DateTime picker, Slider, Modal, Menu, Toast. Real accessibility stays: roles, labels, focus ring, full keyboard use, Esc.
- **Modals** for password entry (login, setup, change, re-auth), registration, merge, confirmation of deletion. Never `alert`/`confirm`/`prompt`.
- Live view: video with canvas overlay of person/face boxes, name and similarity, door area, REC lamp (lit only while `capture.recording`; 대기 otherwise), recording mode, live clock. Newest passages beside it with face thumbnails.
- **Person boxes on video**, live and in playback alike: rectangle around each person and face with name (or 미등록 #n) and similarity, drawn over the video and never burned into it. A 표시 menu in the player toggles all boxes, and separately body, face, name, similarity and door area; remembered per browser, on by default. Shortcut `B`. In playback, boxes follow the video clock through pause, seek, speed change and frame step, interpolated between points and hidden across gaps. Clicking a box opens the person or passage.
- **Timeline** is a primary control: on Live (last hours, click to go back, button back to live) and on 녹화. Canvas drawn; wheel zoom around the cursor from 31 days to 1 minute, drag to pan, tracks for footage, motion and passages (coloured by person state or label), idle gaps plain and offline time clearly marked as an outage, hover preview thumbnail with exact time, playhead, next/previous passage, keyboard control, go-to-time modal, filter by person or label.
- **Labels** are chips, filterable everywhere people appear, editable in place from a passage or a face. A face thumbnail anywhere opens its person and all their passages.
- Sign-in modal offers passkey first when available, then password and the second-factor step. 2FA setup shows a locally made QR code, the secret, and recovery codes with copy and download.
- Say what is wrong plainly: camera offline, no signal, disk low, connection lost with retry.
- Works down to phone width by stacking panes.
