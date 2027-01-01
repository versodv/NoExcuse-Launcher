// Stand-in for the parts of the Windows API that the mods' shader tools use, so that their
// original source compiles on Linux. Everything here was written for the launcher.
#pragma once

#include <cerrno>
#include <climits>
#include <cstdint>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include <fcntl.h>
#include <spawn.h>
#include <strings.h>
#include <sys/wait.h>
#include <unistd.h>

#define WINAPI
#define NTAPI
#define STDMETHODCALLTYPE
#define __declspec(x)
#define VOID void
#define TRUE 1
#define FALSE 0
#define MAX_PATH PATH_MAX

typedef int BOOL;
typedef uint16_t USHORT;
typedef uint32_t UINT, DWORD, ULONG, *PULONG;
typedef uint64_t UINT64;
typedef int32_t LONG, HRESULT;
typedef size_t SIZE_T;
typedef unsigned char *PUCHAR;
typedef void *PVOID, *LPVOID, *HWND;
typedef const char *LPCSTR;
typedef wchar_t WCHAR;
typedef void (*FARPROC)();

struct LUID {
    DWORD LowPart;
    LONG HighPart;
};
union LARGE_INTEGER {
    int64_t QuadPart;
};

struct GUID {
    uintptr_t id = 0;
    bool operator==(const GUID &other) const { return id == other.id; }
};
typedef const GUID &REFIID;
typedef const GUID &REFGUID;
template <class T> inline GUID standInUuid() {
    static const char tag = 0;
    return GUID{reinterpret_cast<uintptr_t>(&tag)};
}
#define __uuidof(T) standInUuid<T>()
#define IID_PPV_ARGS(p) GUID{}, reinterpret_cast<void **>(p)
#define SUCCEEDED(hr) ((hr) >= 0)
#define FAILED(hr) ((hr) < 0)
#define S_OK 0
#define E_NOINTERFACE static_cast<HRESULT>(0x80004002)
#define E_POINTER static_cast<HRESULT>(0x80004003)
#define E_FAIL static_cast<HRESULT>(0x80004005)
#define E_INVALIDARG static_cast<HRESULT>(0x80070057)

struct IUnknown {
    virtual ~IUnknown() = default;
    virtual HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **ppv) {
        if (ppv) *ppv = nullptr;
        return E_NOINTERFACE;
    }
    virtual ULONG STDMETHODCALLTYPE AddRef() { return 1; }
    virtual ULONG STDMETHODCALLTYPE Release() { return 1; }
};

inline int _stricmp(const char *a, const char *b) { return strcasecmp(a, b); }
inline DWORD GetLastError() { return errno; }
inline DWORD GetCurrentProcessId() { return getpid(); }

template <class T> T InterlockedIncrement(T *value) { return __atomic_add_fetch(value, 1, __ATOMIC_SEQ_CST); }
inline void *InterlockedExchangePointer(void **target, void *value) {
    return __atomic_exchange_n(target, value, __ATOMIC_SEQ_CST);
}

// --- Modules. A loaded DLL is only a file to read; its exports are the functions that other
// stand-ins registered. `ntdll.dll` is not there, so the FG tools store packs uncompressed.

struct StandInModule {
    uint32_t signature = 0; // where a real module has its "MZ" header
    std::vector<uint8_t> file;
};
typedef StandInModule *HMODULE;

inline std::unordered_map<std::string, FARPROC> &standInExports() {
    static std::unordered_map<std::string, FARPROC> exports;
    return exports;
}
inline StandInModule &standInLibrary() {
    static StandInModule library;
    return library;
}
inline HMODULE LoadLibraryA(LPCSTR path) {
    std::ifstream f(path, std::ios::binary);
    auto &library = standInLibrary();
    library.file.assign(std::istreambuf_iterator<char>(f), {});
    return library.file.empty() ? nullptr : &library;
}
inline BOOL FreeLibrary(HMODULE) { return TRUE; }
inline HMODULE GetModuleHandleA(LPCSTR) { return nullptr; }
inline FARPROC GetProcAddress(HMODULE module, LPCSTR name) {
    auto it = standInExports().find(name);
    return module && it != standInExports().end() ? it->second : nullptr;
}
inline DWORD GetModuleFileNameA(HMODULE, char *buffer, DWORD size) {
    ssize_t n = readlink("/proc/self/exe", buffer, size - 1);
    buffer[n < 0 ? 0 : n] = '\0';
    return n < 0 ? 0 : n;
}

// The SR tool patches a table of function pointers, which is ordinary memory here.
#define PAGE_READWRITE 4
inline BOOL VirtualProtect(void *, SIZE_T, DWORD, DWORD *old) {
    *old = PAGE_READWRITE;
    return TRUE;
}

// --- Processes, threads and the files that take a process's output

struct StandInHandle {
    int fd = -1;
    pid_t pid = 0;
    int status = 0;
    std::thread thread;
};
typedef StandInHandle *HANDLE;
#define INVALID_HANDLE_VALUE reinterpret_cast<HANDLE>(-1)
#define INFINITE 0xFFFFFFFFu
#define GENERIC_WRITE 0
#define FILE_SHARE_READ 0
#define CREATE_ALWAYS 0
#define FILE_ATTRIBUTE_NORMAL 0
#define STD_INPUT_HANDLE 0
#define STD_ERROR_HANDLE 0
#define STARTF_USESTDHANDLES 0x100

struct SECURITY_ATTRIBUTES {
    DWORD nLength;
    void *lpSecurityDescriptor;
    BOOL bInheritHandle;
};
struct STARTUPINFOA {
    DWORD cb, dwFlags;
    HANDLE hStdInput, hStdOutput, hStdError;
};
struct PROCESS_INFORMATION {
    HANDLE hProcess, hThread;
};
struct SYSTEM_INFO {
    DWORD dwNumberOfProcessors;
};

inline HANDLE GetStdHandle(DWORD) { return nullptr; }
inline HANDLE CreateFileA(LPCSTR path, DWORD, DWORD, SECURITY_ATTRIBUTES *, DWORD, DWORD, HANDLE) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644);
    if (fd < 0) return INVALID_HANDLE_VALUE;
    auto *h = new StandInHandle;
    h->fd = fd;
    return h;
}
inline BOOL CloseHandle(HANDLE h) {
    if (h && h->fd >= 0) close(h->fd);
    delete h;
    return TRUE;
}

/// Splits at spaces outside double quotes. The tools never escape a quote.
inline std::vector<std::string> standInSplit(const char *line) {
    std::vector<std::string> args;
    bool quoted = false, inside = false;
    for (; *line; ++line) {
        if (*line == '"') {
            quoted = !quoted;
        } else if (*line == ' ' && !quoted) {
            inside = false;
            continue;
        }
        if (!inside) args.emplace_back();
        inside = true;
        if (*line != '"') args.back() += *line;
    }
    return args;
}
inline BOOL CreateProcessA(LPCSTR, char *line, void *, void *, BOOL, DWORD, void *, LPCSTR,
                           STARTUPINFOA *si, PROCESS_INFORMATION *pi) {
    std::vector<std::string> args = standInSplit(line);
    std::vector<char *> argv;
    for (auto &a : args) argv.push_back(a.data());
    argv.push_back(nullptr);

    posix_spawn_file_actions_t actions;
    posix_spawn_file_actions_init(&actions);
    if (si->dwFlags & STARTF_USESTDHANDLES) posix_spawn_file_actions_adddup2(&actions, si->hStdOutput->fd, 1);
    pid_t pid = 0;
    int error = posix_spawnp(&pid, argv[0], &actions, nullptr, argv.data(), environ);
    posix_spawn_file_actions_destroy(&actions);
    if (error) {
        errno = error;
        return FALSE;
    }
    pi->hProcess = new StandInHandle;
    pi->hProcess->pid = pid;
    pi->hThread = nullptr;
    return TRUE;
}
inline HANDLE CreateThread(void *, SIZE_T, DWORD (*run)(LPVOID), LPVOID param, DWORD, DWORD *) {
    auto *h = new StandInHandle;
    h->thread = std::thread(run, param);
    return h;
}
inline DWORD WaitForSingleObject(HANDLE h, DWORD) {
    if (h->thread.joinable()) h->thread.join();
    if (h->pid) {
        while (waitpid(h->pid, &h->status, 0) < 0 && errno == EINTR) {}
        h->pid = 0;
    }
    return 0;
}
inline DWORD WaitForMultipleObjects(DWORD count, const HANDLE *handles, BOOL, DWORD timeout) {
    for (DWORD i = 0; i < count; ++i) WaitForSingleObject(handles[i], timeout);
    return 0;
}
inline BOOL GetExitCodeProcess(HANDLE h, DWORD *code) {
    *code = WIFEXITED(h->status) ? WEXITSTATUS(h->status) : 1;
    return TRUE;
}
inline void GetSystemInfo(SYSTEM_INFO *info) {
    unsigned n = std::thread::hardware_concurrency();
    info->dwNumberOfProcessors = n ? n : 4;
}

// --- Executable headers. The SR tool compiles code that patches the loaded DLL's imports. It
// stops at `StandInModule::signature`, so only the members it names have to exist.

#define IMAGE_DOS_SIGNATURE 0x5A4D
#define IMAGE_NT_SIGNATURE 0x00004550
#define IMAGE_NT_OPTIONAL_HDR64_MAGIC 0x20B
#define IMAGE_DIRECTORY_ENTRY_IMPORT 1
#define IMAGE_SNAP_BY_ORDINAL64(ordinal) (((ordinal) >> 63) != 0)

struct IMAGE_DOS_HEADER {
    uint16_t e_magic;
    int32_t e_lfanew;
};
struct IMAGE_DATA_DIRECTORY {
    DWORD VirtualAddress, Size;
};
struct IMAGE_NT_HEADERS64 {
    DWORD Signature;
    struct {
        uint16_t Magic;
        IMAGE_DATA_DIRECTORY DataDirectory[16];
    } OptionalHeader;
};
struct IMAGE_IMPORT_DESCRIPTOR {
    DWORD OriginalFirstThunk, Name, FirstThunk;
};
struct IMAGE_THUNK_DATA64 {
    union {
        uint64_t AddressOfData, Ordinal, Function;
    } u1;
};
struct IMAGE_IMPORT_BY_NAME {
    uint16_t Hint;
    char Name[1];
};
