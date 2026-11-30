@echo off
title VMA - realisateur au son
rem The sound director (ADR 0020): its settings in vma-auto.json next to this file (an
rem example is written there the first time). Stop it with Ctrl+C or by closing the window.
"%~dp0bin\vma-auto.exe" "%~dp0vma-auto.json"
pause
