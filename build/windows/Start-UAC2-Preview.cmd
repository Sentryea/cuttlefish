@echo off
setlocal EnableExtensions DisableDelayedExpansion
if not defined LOCALAPPDATA (
    echo The UAC2 preview requires LOCALAPPDATA. 1>&2
    exit /b 1
)
set "CUTTLEFISH_WINDOWS_BACKEND=uac2"
set "previewConfig=%LOCALAPPDATA%\cuttlefish-uac2-preview\Boards.ron"
if "%~1"=="" goto desktop
"%~dp0cuttlefish-cli.exe" %* --config "%previewConfig%"
exit /b %errorlevel%

:desktop
start "" "%~dp0cuttlefish.exe" --config "%previewConfig%"
exit /b %errorlevel%
