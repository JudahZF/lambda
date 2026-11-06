@echo off
rem Phase V0 guest: one probe per VM port, each on its own RT vCPU (the last vCPUs).
echo lambda-v0: run at %date% %time%
pnputil /enum-devices /class System /connected | findstr /i /c:"IVSHMEM" /c:"Status"
start "port0" /b C:\lambda-v0\vm-probe.exe guest --port 0 --cpu 1
start "port1" /b C:\lambda-v0\vm-probe.exe guest --port 1 --cpu 2
