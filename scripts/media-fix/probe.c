// H.264 HLS via Windows Media Foundation. No game, graphics device or camera.
#define COBJMACROS
#include <windows.h>
#include <initguid.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>

#define LOG(...) do { \
    char msg[128]; DWORD written; \
    int n = wsprintfA(msg, __VA_ARGS__); \
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), msg, n, &written, NULL); \
} while (0)
#define CHECK(call) do { \
    HRESULT hr = (call); \
    if (FAILED(hr)) { LOG("line %d HRESULT %08x\n", __LINE__, hr); ExitProcess(2); } \
} while (0)

void mainCRTStartup(void) {
    WCHAR url[128], format[8];
    IMFSourceReader *reader;
    IMFMediaType *type;
    DWORD stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM;
    if (!GetEnvironmentVariableW(L"URL", url, 128) ||
        !GetEnvironmentVariableW(L"FMT", format, 8)) ExitProcess(1);

    CHECK(CoInitializeEx(NULL, COINIT_MULTITHREADED));
    CHECK(MFStartup(MF_VERSION, MFSTARTUP_FULL));
    CHECK(MFCreateSourceReaderFromURL(url, NULL, &reader));
    CHECK(MFCreateMediaType(&type));
    CHECK(IMFMediaType_SetGUID(type, &MF_MT_MAJOR_TYPE, &MFMediaType_Video));
    CHECK(IMFMediaType_SetGUID(type, &MF_MT_SUBTYPE,
        format[0] == 'I' ? &MFVideoFormat_I420 : &MFVideoFormat_NV12));
    CHECK(IMFSourceReader_SetCurrentMediaType(reader, stream, 0, type));
    IMFMediaType_Release(type);

    int count = 0, seeks = 0;
    for (;;) {
        if (seeks < 6 && count == (seeks + 1) * 80) {
            PROPVARIANT pos = {0};
            pos.vt = VT_I8;
            pos.hVal.QuadPart = (seeks % 2 ? 2 : 60) * 10000000LL;
            CHECK(IMFSourceReader_SetCurrentPosition(reader, &(GUID){0}, &pos));
            seeks++;
        }
        IMFSample *sample = NULL;
        DWORD flags, bytes;
        LONGLONG pts;
        CHECK(IMFSourceReader_ReadSample(reader, stream, 0, NULL, &flags, &pts, &sample));
        if (flags & MF_SOURCE_READERF_ERROR) ExitProcess(3);
        if (sample) {
            CHECK(IMFSample_GetTotalLength(sample, &bytes));
            if (bytes < 852 * 480 * 3 / 2) ExitProcess(4);
            if (!count || (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED)) {
                UINT64 size;
                CHECK(IMFSourceReader_GetCurrentMediaType(reader, stream, &type));
                CHECK(IMFMediaType_GetUINT64(type, &MF_MT_FRAME_SIZE, &size));
                IMFMediaType_Release(type);
                if ((size >> 32) != 852 || (DWORD)size != 480) ExitProcess(5);
            }
            IMFSample_Release(sample);
            count++;
        }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM) break;
    }
    LOG("EOS: %d samples, %d seeks\n", count, seeks);
    IMFSourceReader_Release(reader);
    MFShutdown();
    CoUninitialize();
    // After 480 frames, play the remaining 98 seconds at 24 fps.
    ExitProcess(seeks == 6 && count == 480 + 98 * 24 ? 0 : 6);
}
