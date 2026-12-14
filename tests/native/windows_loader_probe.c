/* Native Windows-only loader inheritance check; never shipped in the product ZIP.
 * Build with MinGW -municode -lopengl32. Run with the absolute runtime/graphics
 * directory. The same probe executable is used by parent and child, no copies.
 */
#include <windows.h>
#include <GL/gl.h>
#include <stdio.h>
#include <wchar.h>

int wmain(int argc, wchar_t **argv) {
    wchar_t executable[32768], directory[32768], expected[32768], loaded[32768];
    /* Keep a real static OpenGL import, resolved by the loader before wmain. */
    (void)glGetString(GL_VERSION);
    if (argc == 3 && wcscmp(argv[1], L"--child") == 0) {
        HMODULE module = GetModuleHandleW(L"opengl32.dll");
        if (!module || !GetModuleFileNameW(module, loaded, 32768)) return 10;
        if (swprintf(expected, 32768, L"%ls\\opengl32.dll", argv[2]) < 0) return 11;
        if (_wcsicmp(loaded, expected) != 0) {
            fwprintf(stderr, L"Unexpected initial OpenGL module: %ls\n", loaded);
            return 12;
        }
        if (!SetDllDirectoryW(NULL)) return 13;
        wprintf(L"PASS: before-main OpenGL import came from %ls\n", loaded);
        return 0;
    }
    if (argc != 2) {
        fwprintf(stderr, L"Usage: windows-loader-probe.exe ABSOLUTE_RUNTIME_GRAPHICS_DIRECTORY\n");
        return 2;
    }
    if (!GetModuleFileNameW(NULL, executable, 32768) || !GetFullPathNameW(argv[1], 32768, directory, NULL)) return 3;
    wchar_t command[32768];
    if (swprintf(command, 32768, L"\"%ls\" --child \"%ls\"", executable, directory) < 0) return 4;
    STARTUPINFOW startup = {0};
    PROCESS_INFORMATION process = {0};
    startup.cb = sizeof(startup);
    if (!SetDllDirectoryW(directory)) return 5;
    BOOL started = CreateProcessW(executable, command, NULL, NULL, FALSE, 0, NULL, NULL, &startup, &process);
    BOOL restored = SetDllDirectoryW(NULL);
    if (!started) return 6;
    WaitForSingleObject(process.hProcess, INFINITE);
    DWORD code = 7;
    GetExitCodeProcess(process.hProcess, &code);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    return restored ? (int)code : 8;
}
