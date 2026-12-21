#!/bin/bash
# Captura a janela do PrismCast numa resolução fixa (Linux + Xvfb + Mesa).
# Requer: Xvfb, ImageMagick (import), libxkbcommon-x11-0, mesa-vulkan-drivers.
# Ex.: scripts/ui-shot.sh 1366x768 studio /tmp/studio.png
# uso: runshot.sh LxA tab saida.png [segundos] [binario] [onboarding=0|1]
# Desfoque real (como numa placa de vídeo): PRISMCAST_NO_REAL_BLUR=0 PRISMCAST_FORCE_REAL_BLUR=1.
# Depuração de popups: PRISMCAST_DEBUG_OPEN=palette | addsource[:categoria[:sel]] | preflight |
#   endconfirm | quitconfirm | filters | advaudio | settings:<n>[:advanced] | stats | logs |
#   autoconfig | obsimport | banners | toast | emptyscene | chatwindow. Abre o popup logo após 2 s (estado falso
#   só em memória, nada é salvo). Ex.: PRISMCAST_DEBUG_OPEN=addsource:image:sel scripts/ui-shot.sh 960x600 studio /tmp/x.png 15
size=$1; tab=$2; out=$3; wait=${4:-15}; bin=${5:-/home/user/PrismCast/target/debug/prismcast}; ob=${6:-0}
W=${size%x*}; H=${size#*x}
export HOME=/tmp/pchome_$$; mkdir -p $HOME/.config/PrismCast
if [ "$ob" = "0" ]; then echo '{"onboardingCompleted":true}' > $HOME/.config/PrismCast/prismcast-settings.json; fi
# Display pelo PID: capturas em paralelo não disputam o mesmo número.
D=:$((100 + $$ % 800))
Xvfb $D -screen 0 ${W}x${H}x24 >/dev/null 2>&1 & XP=$!
sleep 1
DISPLAY=$D PRISMCAST_WINDOW_SIZE=${W}x${H} PRISMCAST_START_TAB=$tab PRISMCAST_NO_DIALOG=1 PRISMCAST_NO_REAL_BLUR=${PRISMCAST_NO_REAL_BLUR-1} WGPU_BACKEND=vulkan "$bin" >/tmp/pc_run_$$.log 2>&1 & AP=$!
sleep $wait
DISPLAY=$D import -window root "$out" 2>/dev/null
kill $AP 2>/dev/null; sleep 0.5; kill -9 $AP 2>/dev/null; kill $XP 2>/dev/null; wait 2>/dev/null
grep -i "panic\|fatal" /tmp/pc_run_$$.log | head -3
rm -rf $HOME
