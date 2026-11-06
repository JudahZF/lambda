@echo off
rem Phase V0 guest. Probe mode: one probe per VM port on its own RT vCPU (the last vCPUs).
rem Agent mode: the guest agent with the real worker and scanner, and the test plug-ins.
echo lambda-v0: run at %date% %time%
call C:\lambda-v0\setup.cmd
if exist C:\lambda-v0\agent.mode goto agent
start "port0" /b C:\lambda-v0\vm-probe.exe guest --port 0 --cpu 1
start "port1" /b C:\lambda-v0\vm-probe.exe guest --port 1 --cpu 2
goto :eof
:agent
if exist C:\lambda-v0\vst3 xcopy /y /e /q /i C:\lambda-v0\vst3 "C:\Program Files\Common Files\VST3" >nul
start "agent" /b C:\lambda-v0\sp-vm-agent.exe --worker C:\lambda-v0\sp-plugin-worker.exe --scanner C:\lambda-v0\sp-plugin-scanner.exe --image-id C:\lambda-v0\image-id.txt
echo lambda-v0: agent started
