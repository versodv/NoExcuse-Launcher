// Stand-in for AMD's FSR 4.1.2 library. The real one is a Windows DLL that hands the shaders it
// wants to Direct3D. This one hands over the same shaders, read from the DLL file at the
// positions listed in fsr412_shaders.h. See windows.h.
#pragma once

#include "ffx_api.h"
#include "ffx_api_types.h"
#include "ffx_upscale.h"
#include "fsr412_shaders.h"
#include <cstdio>
#include <d3d12.h>

#define FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12 0x0000002u
struct ffxCreateBackendDX12Desc {
    ffxApiHeader header;
    ID3D12Device *device;
};

struct StandInUpscaler {
    ID3D12Device *device;
    uint32_t flags;
};

inline ffxReturnCode_t standInCreateContext(ffxContext *context, ffxApiHeader *header, const void *) {
    auto *upscale = reinterpret_cast<ffxCreateContextDescUpscale *>(header);
    auto *backend = reinterpret_cast<ffxCreateBackendDX12Desc *>(header->pNext);
    *context = new StandInUpscaler{backend->device, upscale->flags};
    return FFX_API_RETURN_OK;
}

inline ffxReturnCode_t standInDestroyContext(ffxContext *context, const void *) {
    delete static_cast<StandInUpscaler *>(*context);
    return FFX_API_RETURN_OK;
}

inline ffxReturnCode_t standInDispatch(ffxContext *context, const ffxApiHeader *header) {
    auto *upscaler = static_cast<StandInUpscaler *>(*context);
    auto *dispatch = reinterpret_cast<const ffxDispatchDescUpscale *>(header);
    const char *gpu = getenv("NOEXCUSE_FSR4_SHADERS");
    const bool rdna2 = gpu && !strcmp(gpu, "rdna2");
    const bool above1080p = dispatch->upscaleSize.height > 1080;
    // Ultra Performance scales by 3, the next lower preset by 2.
    const bool ultraPerformance = dispatch->renderSize.height * 5 < dispatch->upscaleSize.height * 2;
    const auto &offsets = FSR412_OFFSETS[rdna2][above1080p][ultraPerformance];

    const auto &dll = standInLibrary().file;
    for (size_t i = 0; i < FSR412_SHADERS; ++i) {
        if (FSR412_FLAGS[i].create != upscaler->flags || FSR412_FLAGS[i].dispatch != dispatch->flags) continue;
        const size_t at = offsets[i];
        uint32_t size = 0;
        if (at + 28 <= dll.size() && !memcmp(&dll[at], "DXBC", 4)) memcpy(&size, &dll[at + 24], 4);
        if (size < 28 || size > dll.size() - at) {
            fprintf(stderr, "ERROR: No shader at 0x%zX in this FSR 4.1.2 DLL\n", at);
            exit(1);
        }
        D3D12_COMPUTE_PIPELINE_STATE_DESC desc{nullptr, {&dll[at], size}};
        void *pipeline = nullptr;
        // Entry 11 is CreateComputePipelineState.
        reinterpret_cast<StandInCreateShader>(upscaler->device->table[11])(upscaler->device, &desc, GUID{}, &pipeline);
    }
    return FFX_API_RETURN_OK;
}

static const bool standInRegistered = [] {
    auto &exports = standInExports();
    exports["ffxCreateContext"] = reinterpret_cast<FARPROC>(standInCreateContext);
    exports["ffxDestroyContext"] = reinterpret_cast<FARPROC>(standInDestroyContext);
    exports["ffxDispatch"] = reinterpret_cast<FARPROC>(standInDispatch);
    return true;
}();
