#pragma once

// Include after sysvad.h. The adapter and WaveRT hooks keep the SysVAD patch small.
NTSTATUS CuttlefishInitialize(PDRIVER_OBJECT driver);
void CuttlefishUnload();
NTSTATUS CuttlefishStart(PDEVICE_OBJECT device, PADAPTERCOMMON adapter);
void CuttlefishStop(PDEVICE_OBJECT device, bool removing);
void CuttlefishRetain(PVOID context);
void CuttlefishRelease(PVOID context);
void CuttlefishClearRender(PVOID context);
void CuttlefishDma(PVOID context, bool capture, BYTE* buffer, ULONG bytes,
                  ULONGLONG linear_position, ULONGLONG displacement);
