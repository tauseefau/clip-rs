Kinemara — free screen recorder & video editor
Version {{VERSION}}
====================================================================

Website:        https://diyyourdata.com
Report a bug:   tauseef@diyyourdata.com (subject: Kinemara bug report)

Run kinemara.exe. Your default browser opens http://127.0.0.1:3001 and the app
runs on your own computer: no account required for local recording.

Keep kinemara.exe, ffmpeg.exe and ffprobe.exe together in this folder.
Keep the console window open while you use Kinemara. Close it (or press Ctrl+C)
to quit.

Your recordings, brand assets (watermark/music) and database are stored in:
    %LOCALAPPDATA%\Kinemara
Existing installations keep using %LOCALAPPDATA%\Clip.
Uninstalling Kinemara does not delete that folder.

Optional options:
    kinemara.exe --port 8080          listen on another port (default 3001)
    kinemara.exe --data D:\KinemaraData   keep recordings in another folder
    kinemara.exe --token secret       require a token to open the app
    kinemara.exe --no-open            do not open the browser automatically
    kinemara.exe --help               list all options

When you use --token, the browser link opened by Kinemara includes the token
once; later visits in that browser work without it. You can also open
    http://127.0.0.1:3001/?token=<your token>
in another browser.

Recording works best in desktop Chrome, Edge or Firefox: click Record,
choose a screen/window/tab to share, and (optionally) your camera and
microphone. The editor's Edit button lets you trim, cut, caption, add
zooms, watermark and music, then render. Renders appear in your Library
and can be downloaded as MP4 or as a YouTube upload package (zip).

What's included:
  - Record, Library, Watch + timestamped comments
  - Edit: trim, cuts, remove silence, text overlays, captions, zooms,
    format (16:9 / 9:16 / 1:1), speed, loudness normalization, denoise,
    watermark, music with ducking
  - Render, MP4 export, thumbnails, SRT captions, metadata, upload package
  - Stitch multiple recordings

Not included in this build:
  - Command-line / MCP agent integrations

Reporting a bug
---------------
Email tauseef@diyyourdata.com with a short description of what happened,
what you expected, and (if possible) the console window output from Kinemara.
More from diyyourdata at https://diyyourdata.com

Notes:
  - This build is not code-signed, so Windows SmartScreen may warn you the
    first time: click "More info" then "Run anyway".
  - Fonts and the web interface are built into kinemara.exe; nothing else needs
    to be installed.
  - The installer and shortcuts use kinemara.ico (the Kinemara logo).

Licence: MIT (see LICENSE). DejaVu fonts are under their own licence.
ffmpeg.exe and ffprobe.exe are from the gyan.dev release essentials build
(GPLv3); see LICENSE-ffmpeg.txt.
