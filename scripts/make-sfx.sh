#!/usr/bin/env bash
# Builds Kinemara's built-in sound effects with ffmpeg alone, so they are our own work (CC0, no downloads).
# Usage: scripts/make-sfx.sh   (writes public/sfx/<id>.mp3; rerun after changing a recipe)
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=public/sfx
mkdir -p "$OUT"
mk() { # id duration expression [extra filter]
  ffmpeg -loglevel error -y -f lavfi -i "aevalsrc=exprs='$3':s=44100:d=$2" \
    -af "${4:-anull},alimiter=limit=0.9" -ac 1 -c:a libmp3lame -q:a 4 "$OUT/$1.mp3"
}
noise() { # id duration filter
  ffmpeg -loglevel error -y -f lavfi -i "anoisesrc=d=$2:c=pink:a=0.6:s=44100" \
    -af "$3,alimiter=limit=0.9" -ac 1 -c:a libmp3lame -q:a 4 "$OUT/$1.mp3"
}
noise whoosh  0.8 "highpass=f=300,lowpass=f=3500,afade=t=in:d=0.35,afade=t=out:st=0.4:d=0.4,volume=4"
noise swoosh  0.4 "highpass=f=900,lowpass=f=6000,afade=t=in:d=0.15,afade=t=out:st=0.2:d=0.2,volume=5"
mk pop      0.15 "sin(2*PI*(380*t+40*(1-exp(-t*40))))*exp(-t*30)"
mk click    0.04 "(random(0)*2-1)*exp(-t*350)"
mk ding     1.2  "(sin(2*PI*1320*t)+0.3*sin(2*PI*2640*t))*exp(-t*4)*0.6"
mk chime    1.0  "(sin(2*PI*880*t)*exp(-t*6)+between(t,0.15,1)*sin(2*PI*1320*(t-0.15))*exp(-(t-0.15)*5))*0.5"
mk notify   0.5  "(between(t,0,0.12)*sin(2*PI*988*t)+between(t,0.14,0.5)*sin(2*PI*1319*t)*exp(-(t-0.14)*8))*0.6"
mk riser    1.5  "sin(2*PI*(200*t+250*t*t))*(t/1.5)*0.7"
mk thud     0.5  "(sin(2*PI*60*t)+0.5*sin(2*PI*90*t))*exp(-t*9)*0.9"
mk typing   1.0  "(random(0)*2-1)*exp(-mod(t,0.13)*260)*0.7"
mk shutter  0.3  "(random(0)*2-1)*(exp(-t*90)+between(t,0.12,0.3)*exp(-(t-0.12)*70))*0.8"
noise swell   1.8 "lowpass=f=1800,afade=t=in:d=1.4,afade=t=out:st=1.45:d=0.35,volume=2.5"
ls "$OUT"
