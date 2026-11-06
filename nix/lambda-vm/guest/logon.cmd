@echo off
rem The Lambda VM guest, every logon: the drivers and tuning of this D: image, then the agent.
rem %1 is the D: image's drive. The agent runs in this session, so editors show on the screen.
call %1\lambda\setup.cmd %1
start "lambda agent" /b %1\lambda\sp-vm-agent.exe --worker %1\lambda\sp-plugin-worker.exe --image-id %1\lambda\image-id.txt
