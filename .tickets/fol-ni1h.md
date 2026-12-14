---
id: fol-ni1h
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, video, audit-03, audit-01]
---
# Fix ActiveStream::stop_and_cleanup UI deadlock on ffmpeg -re and key video sessions by (TabId, BlockId)

Audit 03 R-01, R-08 & Audit 01 F03: ActiveStream::stop_and_cleanup joins the decode worker on the UI thread without killing ffmpeg, deadlocking UI on pause/seek/mute/close. media.video_players keys by (PaneId, block_idx) instead of (TabId, BlockId), causing an unstoppable 30 fps VideoPlaybackTick spin after edits above a playing video and wrong-tab frame bleed. Also offload synchronous ffprobe/ffmpeg calls.

