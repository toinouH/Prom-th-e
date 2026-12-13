@echo off
rem SPDX-License-Identifier: MIT
rem Essai de connexion sans le jeu : lance le serveur bouchon (tools\orpheus-bouchon.exe)
rem dans sa propre fenêtre, puis Prométhée connecté dessus avec le runtime du bouchon.
rem Le journal du client va dans journal-bouchon.txt, à côté de ce script.
rem Usage : double-clic, ou  essai-bouchon.bat [backend] [héros] [carte]
rem Avec une carte (ex. practice-range) dont le paquet a un collision.bin, le
rem bouchon simule le joueur dans sa géométrie, comme la prédiction du client.
chcp 65001 >nul
setlocal

set "DIR=%~dp0"
set "EXE=%DIR%promethee.exe"
set "BOUCHON=%DIR%tools\orpheus-bouchon.exe"
set "RUNTIME=%DIR%runtime-bouchon"
if not exist "%EXE%" (
    echo promethee.exe introuvable a cote de ce script : %DIR%
    pause
    exit /b 1
)
if not exist "%BOUCHON%" (
    echo tools\orpheus-bouchon.exe introuvable : %DIR%tools
    pause
    exit /b 1
)

set "BACKEND=%~1"
if "%BACKEND%"=="" set "BACKEND=auto"
set "HERO=%~2"
set "MAP=%~3"
set "SERVER_ARGS=--bind 127.0.0.1"
if not "%MAP%"=="" if exist "%DIR%resources\maps\%MAP%\collision.bin" set "SERVER_ARGS=%SERVER_ARGS% --collision "%DIR%resources\maps\%MAP%\collision.bin""

rem Écoute seulement en local : pas d'alerte du pare-feu Windows.
echo Démarrage du serveur bouchon...
start "orpheus-bouchon" "%BOUCHON%" %SERVER_ARGS%
timeout /t 1 /nobreak >nul

echo Lancement de Prométhée (backend %BACKEND%), journal : journal-bouchon.txt
rem Sans héros en argument, celui de [preview] dans promethee.toml.
set "ARGS=--connect 127.0.0.1 --protocol orpheus --name Testeur --runtime "%RUNTIME%""
if not "%HERO%"=="" set "ARGS=%ARGS% --hero %HERO%"
if not "%MAP%"=="" set "ARGS=%ARGS% --map %MAP%"
if /i not "%BACKEND%"=="auto" set "ARGS=%ARGS% --backend %BACKEND%"
"%EXE%" %ARGS% > "%DIR%journal-bouchon.txt" 2>&1
set "CODE=%ERRORLEVEL%"

echo Prométhée s'est arrêté (code %CODE%). Arrêt du serveur bouchon.
taskkill /im orpheus-bouchon.exe /f >nul 2>&1
if "%~1"=="" pause
exit /b %CODE%
