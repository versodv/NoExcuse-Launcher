// Stand-in for DXGI: one adapter, the GPU that the launcher detected. See windows.h.
#pragma once

#include <cstdlib>
#include <windows.h>

#define DXGI_ERROR_NOT_FOUND static_cast<HRESULT>(0x887A0002)

enum DXGI_FORMAT {
    DXGI_FORMAT_R16G16B16A16_FLOAT = 10,
    DXGI_FORMAT_R16G16_FLOAT = 34,
    DXGI_FORMAT_R32_FLOAT = 41,
};

struct DXGI_ADAPTER_DESC1 {
    WCHAR Description[128];
    UINT VendorId, DeviceId;
};
struct IDXGIAdapter1 {
    HRESULT GetDesc1(DXGI_ADAPTER_DESC1 *desc) {
        const char *id = getenv("NOEXCUSE_GPU_DEVICE_ID");
        *desc = {L"AMD GPU", 0x1002, id ? static_cast<UINT>(strtoul(id, nullptr, 16)) : 0};
        return S_OK;
    }
    void Release() {}
};
struct IDXGIFactory6 {
    HRESULT EnumAdapters1(UINT index, IDXGIAdapter1 **adapter) {
        static IDXGIAdapter1 gpu;
        *adapter = index == 0 ? &gpu : nullptr;
        return index == 0 ? S_OK : DXGI_ERROR_NOT_FOUND;
    }
    void Release() {}
};
inline HRESULT CreateDXGIFactory1(REFIID, void **factory) {
    static IDXGIFactory6 instance;
    *factory = &instance;
    return S_OK;
}
