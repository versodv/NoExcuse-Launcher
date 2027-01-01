// Stand-in for DXGI: one adapter, the GPU that the launcher detected. See windows.h.
#pragma once

#include <cstdlib>
#include <windows.h>

#define DXGI_ERROR_NOT_FOUND static_cast<HRESULT>(0x887A0002)
#define DXGI_ADAPTER_FLAG_SOFTWARE 2u

enum DXGI_FORMAT {
    DXGI_FORMAT_R16G16B16A16_FLOAT = 10,
    DXGI_FORMAT_R16G16_FLOAT = 34,
    DXGI_FORMAT_R32_FLOAT = 41,
};
enum DXGI_MEMORY_SEGMENT_GROUP {
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL = 0,
};
enum DXGI_FEATURE {
    DXGI_FEATURE_PRESENT_ALLOW_TEARING = 0,
};
enum DXGI_GPU_PREFERENCE {
    DXGI_GPU_PREFERENCE_UNSPECIFIED = 0,
};

struct IDXGIOutput;
struct IDXGISwapChain;
struct IDXGISwapChain1;
struct DXGI_SWAP_CHAIN_DESC {};
struct DXGI_SWAP_CHAIN_DESC1 {};
struct DXGI_SWAP_CHAIN_FULLSCREEN_DESC {};
struct DXGI_QUERY_VIDEO_MEMORY_INFO {};

struct DXGI_ADAPTER_DESC {
    WCHAR Description[128];
    UINT VendorId, DeviceId;
    SIZE_T DedicatedVideoMemory;
};
struct DXGI_ADAPTER_DESC1 {
    WCHAR Description[128];
    UINT VendorId, DeviceId;
    SIZE_T DedicatedVideoMemory;
    UINT Flags;
};
struct DXGI_ADAPTER_DESC2 : DXGI_ADAPTER_DESC1 {};
struct DXGI_ADAPTER_DESC3 : DXGI_ADAPTER_DESC1 {};

struct IDXGIObject : IUnknown {
    virtual HRESULT STDMETHODCALLTYPE SetPrivateData(REFGUID, UINT, const void *) { return S_OK; }
    virtual HRESULT STDMETHODCALLTYPE SetPrivateDataInterface(REFGUID, const IUnknown *) { return S_OK; }
    virtual HRESULT STDMETHODCALLTYPE GetPrivateData(REFGUID, UINT *, void *) { return E_FAIL; }
    virtual HRESULT STDMETHODCALLTYPE GetParent(REFIID, void **p) {
        if (p) *p = nullptr;
        return E_NOINTERFACE;
    }
};

struct IDXGIAdapter : IDXGIObject {
    virtual HRESULT STDMETHODCALLTYPE EnumOutputs(UINT, IDXGIOutput **pp) {
        if (pp) *pp = nullptr;
        return DXGI_ERROR_NOT_FOUND;
    }
    virtual HRESULT STDMETHODCALLTYPE GetDesc(DXGI_ADAPTER_DESC *desc) {
        const char *id = getenv("NOEXCUSE_GPU_DEVICE_ID");
        *desc = {L"AMD GPU", 0x1002, id ? static_cast<UINT>(strtoul(id, nullptr, 16)) : 0, 0};
        return S_OK;
    }
    virtual HRESULT STDMETHODCALLTYPE CheckInterfaceSupport(REFGUID, LARGE_INTEGER *) { return E_NOINTERFACE; }
};

struct IDXGIAdapter1 : IDXGIAdapter {
    virtual HRESULT STDMETHODCALLTYPE GetDesc1(DXGI_ADAPTER_DESC1 *desc) {
        const char *id = getenv("NOEXCUSE_GPU_DEVICE_ID");
        *desc = {L"AMD GPU", 0x1002, id ? static_cast<UINT>(strtoul(id, nullptr, 16)) : 0, 0, 0};
        return S_OK;
    }
};

struct IDXGIAdapter2 : IDXGIAdapter1 {
    virtual HRESULT STDMETHODCALLTYPE GetDesc2(DXGI_ADAPTER_DESC2 *desc) { return GetDesc1(desc); }
};

struct IDXGIAdapter3 : IDXGIAdapter2 {
    virtual HRESULT STDMETHODCALLTYPE RegisterHardwareContentProtectionTeardownStatusEvent(HANDLE, DWORD *) {
        return E_NOINTERFACE;
    }
    virtual void STDMETHODCALLTYPE UnregisterHardwareContentProtectionTeardownStatus(DWORD) {}
    virtual HRESULT STDMETHODCALLTYPE QueryVideoMemoryInfo(UINT, DXGI_MEMORY_SEGMENT_GROUP,
                                                           DXGI_QUERY_VIDEO_MEMORY_INFO *) {
        return E_NOINTERFACE;
    }
    virtual HRESULT STDMETHODCALLTYPE SetVideoMemoryReservation(UINT, DXGI_MEMORY_SEGMENT_GROUP, UINT64) {
        return E_NOINTERFACE;
    }
    virtual HRESULT STDMETHODCALLTYPE RegisterVideoMemoryBudgetChangeNotificationEvent(HANDLE, DWORD *) {
        return E_NOINTERFACE;
    }
    virtual void STDMETHODCALLTYPE UnregisterVideoMemoryBudgetChangeNotification(DWORD) {}
};

struct IDXGIAdapter4 : IDXGIAdapter3 {
    virtual HRESULT STDMETHODCALLTYPE GetDesc3(DXGI_ADAPTER_DESC3 *desc) { return GetDesc1(desc); }
};

struct IDXGIFactory : IDXGIObject {
    virtual HRESULT STDMETHODCALLTYPE EnumAdapters(UINT index, IDXGIAdapter **adapter) {
        static IDXGIAdapter4 gpu;
        *adapter = index == 0 ? &gpu : nullptr;
        return index == 0 ? S_OK : DXGI_ERROR_NOT_FOUND;
    }
    virtual HRESULT STDMETHODCALLTYPE MakeWindowAssociation(HWND, UINT) { return S_OK; }
    virtual HRESULT STDMETHODCALLTYPE GetWindowAssociation(HWND *) { return E_FAIL; }
    virtual HRESULT STDMETHODCALLTYPE CreateSwapChain(IUnknown *, DXGI_SWAP_CHAIN_DESC *, IDXGISwapChain **) {
        return E_NOINTERFACE;
    }
    virtual HRESULT STDMETHODCALLTYPE CreateSoftwareAdapter(HMODULE, IDXGIAdapter **) { return E_NOINTERFACE; }
};

struct IDXGIFactory1 : IDXGIFactory {
    virtual HRESULT STDMETHODCALLTYPE EnumAdapters1(UINT index, IDXGIAdapter1 **adapter) {
        static IDXGIAdapter4 gpu;
        *adapter = index == 0 ? &gpu : nullptr;
        return index == 0 ? S_OK : DXGI_ERROR_NOT_FOUND;
    }
    virtual BOOL STDMETHODCALLTYPE IsCurrent() { return TRUE; }
};

struct IDXGIFactory2 : IDXGIFactory1 {
    virtual BOOL STDMETHODCALLTYPE IsWindowedStereoEnabled() { return FALSE; }
    virtual HRESULT STDMETHODCALLTYPE CreateSwapChainForHwnd(IUnknown *, HWND, const DXGI_SWAP_CHAIN_DESC1 *,
                                                             const DXGI_SWAP_CHAIN_FULLSCREEN_DESC *, IDXGIOutput *,
                                                             IDXGISwapChain1 **) {
        return E_NOINTERFACE;
    }
    virtual HRESULT STDMETHODCALLTYPE CreateSwapChainForCoreWindow(IUnknown *, IUnknown *,
                                                                   const DXGI_SWAP_CHAIN_DESC1 *, IDXGIOutput *,
                                                                   IDXGISwapChain1 **) {
        return E_NOINTERFACE;
    }
    virtual HRESULT STDMETHODCALLTYPE GetSharedResourceAdapterLuid(HANDLE, LUID *) { return E_NOINTERFACE; }
    virtual HRESULT STDMETHODCALLTYPE RegisterStereoStatusWindow(HWND, UINT, DWORD *) { return E_NOINTERFACE; }
    virtual HRESULT STDMETHODCALLTYPE RegisterStereoStatusEvent(HANDLE, DWORD *) { return E_NOINTERFACE; }
    virtual void STDMETHODCALLTYPE UnregisterStereoStatus(DWORD) {}
    virtual HRESULT STDMETHODCALLTYPE RegisterOcclusionStatusWindow(HWND, UINT, DWORD *) { return E_NOINTERFACE; }
    virtual HRESULT STDMETHODCALLTYPE RegisterOcclusionStatusEvent(HANDLE, DWORD *) { return E_NOINTERFACE; }
    virtual void STDMETHODCALLTYPE UnregisterOcclusionStatus(DWORD) {}
    virtual HRESULT STDMETHODCALLTYPE CreateSwapChainForComposition(IUnknown *, const DXGI_SWAP_CHAIN_DESC1 *,
                                                                    IDXGIOutput *, IDXGISwapChain1 **) {
        return E_NOINTERFACE;
    }
};

struct IDXGIFactory3 : IDXGIFactory2 {
    virtual UINT STDMETHODCALLTYPE GetCreationFlags() { return 0; }
};

struct IDXGIFactory4 : IDXGIFactory3 {
    virtual HRESULT STDMETHODCALLTYPE EnumAdapterByLuid(LUID, REFIID, void **) { return E_NOINTERFACE; }
    virtual HRESULT STDMETHODCALLTYPE EnumWarpAdapter(REFIID, void **) { return E_NOINTERFACE; }
};

struct IDXGIFactory5 : IDXGIFactory4 {
    virtual HRESULT STDMETHODCALLTYPE CheckFeatureSupport(DXGI_FEATURE, void *, UINT) { return E_NOINTERFACE; }
};

struct IDXGIFactory6 : IDXGIFactory5 {
    virtual HRESULT STDMETHODCALLTYPE EnumAdapterByGpuPreference(UINT, DXGI_GPU_PREFERENCE, REFIID, void **) {
        return E_NOINTERFACE;
    }
};

inline HRESULT CreateDXGIFactory1(REFIID, void **factory) {
    static IDXGIFactory6 instance;
    *factory = &instance;
    return S_OK;
}
