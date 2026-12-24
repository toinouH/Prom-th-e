@echo off
rem SPDX-License-Identifier: MIT
rem Mesure la vitesse du jeu sur cette machine (OpenGL, carte practice-range
rem importee dans resources\maps). Le rapport est captures\machine\rapport.txt.
chcp 65001 >nul
cd /d "%~dp0"
echo Mesure en cours : des trajets de quelques secondes, puis la fenetre se ferme.
promethee.exe --captures machine.toml --backend gl %*
if errorlevel 1 (
  echo.
  echo La mesure a echoue : voir le message ci-dessus.
) else (
  echo.
  type captures\machine\rapport.txt
)
pause
