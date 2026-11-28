@echo off
rem SPDX-License-Identifier: MIT
rem Lance Prométhée avec le backend graphique choisi.
rem À placer à côté de promethee.exe (dossier du snapshot Windows).
rem Usage : double-clic pour le menu, ou  lancer-promethee.bat dx12|vulkan|gl|auto
chcp 65001 >nul
setlocal

set "EXE=%~dp0promethee.exe"
if not exist "%EXE%" (
    echo promethee.exe introuvable a cote de ce script : %~dp0
    pause
    exit /b 1
)

set "BACKEND=%~1"
if not "%BACKEND%"=="" goto lancer

echo.
echo   Prométhée - choix du backend graphique
echo.
echo   1. DirectX 12  (défaut Windows)
echo   2. Vulkan
echo   3. OpenGL      (secours vieux GPU, ex. Intel HD 4400)
echo   4. Automatique (DX12, puis OpenGL en secours)
echo.
choice /c 1234 /n /m "Ton choix [1-4] : "
if errorlevel 4 set "BACKEND=auto"   & goto lancer
if errorlevel 3 set "BACKEND=gl"     & goto lancer
if errorlevel 2 set "BACKEND=vulkan" & goto lancer
set "BACKEND=dx12"

:lancer
echo.
if /i "%BACKEND%"=="auto" (
    echo Lancement en mode automatique...
    "%EXE%"
) else (
    echo Lancement avec le backend %BACKEND%...
    "%EXE%" --backend %BACKEND%
)

echo.
echo Prométhée s'est arrêté (code %ERRORLEVEL%).
if not "%~1"=="" exit /b %ERRORLEVEL%
pause
