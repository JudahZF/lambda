@echo off
rem Phase V0 guest: the agent, and one probe per VM port on its own RT vCPU (the last vCPUs).
echo lambda-v0: run at %date% %time%
call C:\lambda-v0\setup.cmd
if exist C:\lambda-v0\sp-vm-agent.exe start "agent" /b C:\lambda-v0\sp-vm-agent.exe --worker C:\lambda-v0\vm-probe.exe
start "port0" /b C:\lambda-v0\vm-probe.exe guest --port 0 --cpu 1
start "port1" /b C:\lambda-v0\vm-probe.exe guest --port 1 --cpu 2
