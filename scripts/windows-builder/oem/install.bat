@echo off
rem Runs once, as administrator, when Windows finishes installing.
powershell -NoProfile -ExecutionPolicy Bypass -File C:\OEM\setup-ssh.ps1 > C:\OEM\setup-ssh.log 2>&1
