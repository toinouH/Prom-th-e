@echo off
rem SPDX-License-Identifier: MIT
rem Essai en réseau avec le serveur de Prométhée (tools\promethee-server.exe,
rem protocole natif) : lance le serveur dans sa propre fenêtre, puis Prométhée
rem connecté dessus. Aucun fichier d'Overwatch n'est lu ni modifié.
rem Le journal du client va dans journal-serveur.txt, à côté de ce script.
rem Usage : double-clic, ou  essai-serveur.bat [backend] [héros] [carte] [joueurs]
rem Avec une carte (ex. practice-range) dont le paquet a un collision.bin, le
rem serveur simule les joueurs dans sa géométrie, comme la prédiction du client.
rem [joueurs] : nombre de clients lancés (1 par défaut, 2 pour se voir).
chcp 65001 >nul
setlocal

set "DIR=%~dp0"
set "EXE=%DIR%promethee.exe"
set "SERVER=%DIR%tools\promethee-server.exe"
if not exist "%EXE%" (
    echo promethee.exe introuvable a cote de ce script : %DIR%
    pause
    exit /b 1
)
if not exist "%SERVER%" (
    echo tools\promethee-server.exe introuvable : %DIR%tools
    pause
    exit /b 1
)

set "BACKEND=%~1"
if "%BACKEND%"=="" set "BACKEND=auto"
set "HERO=%~2"
set "MAP=%~3"
set "PLAYERS=%~4"
if "%PLAYERS%"=="" set "PLAYERS=1"
rem Écoute seulement en local : pas d'alerte du pare-feu Windows.
set "SERVER_ARGS=--bind 127.0.0.1 --resources "%DIR%resources""
if not "%MAP%"=="" set "SERVER_ARGS=%SERVER_ARGS% --map %MAP%"

echo Démarrage du serveur de Prométhée...
start "promethee-server" "%SERVER%" %SERVER_ARGS%
timeout /t 1 /nobreak >nul

set "ARGS=--connect 127.0.0.1 --protocol promethee"
if not "%HERO%"=="" set "ARGS=%ARGS% --hero %HERO%"
if not "%MAP%"=="" set "ARGS=%ARGS% --map %MAP%"
if /i not "%BACKEND%"=="auto" set "ARGS=%ARGS% --backend %BACKEND%"

rem Joueurs supplémentaires dans leurs propres fenêtres (journal-serveur-<n>.txt).
for /l %%N in (2,1,%PLAYERS%) do (
    start "Prométhée %%N" cmd /c ""%EXE%" %ARGS% --name Joueur%%N > "%DIR%journal-serveur-%%N.txt" 2>&1"
)

echo Lancement de Prométhée (backend %BACKEND%), journal : journal-serveur.txt
"%EXE%" %ARGS% --name Joueur1 > "%DIR%journal-serveur.txt" 2>&1
set "CODE=%ERRORLEVEL%"

echo Prométhée s'est arrêté (code %CODE%). Arrêt du serveur.
taskkill /im promethee-server.exe /f >nul 2>&1
if "%~1"=="" pause
exit /b %CODE%
