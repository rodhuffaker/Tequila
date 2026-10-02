#define COBJMACROS
#include <windows.h>
#include <objbase.h>
#include <ole2.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

int entry(void) {
    IStorage *storage = NULL;
    IStream *stream = NULL, *opened = NULL;
    ULONG done = 0;
    LARGE_INTEGER zero = {0};
    ULARGE_INTEGER position = {0};
    char input[] = "stream round trip";
    char output[sizeof(input)] = {0};
    CHECK(StgCreateDocfile(NULL, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE,
                           0, &storage) == S_OK);
    CHECK(storage != NULL);
    CHECK(IStorage_CreateStream(storage, L"content", STGM_CREATE | STGM_READWRITE |
                                STGM_SHARE_EXCLUSIVE, 0, 0, &stream) == S_OK);
    CHECK(stream != NULL);
    CHECK(IStream_Write(stream, input, sizeof(input), &done) == S_OK && done == sizeof(input));
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, &position) == S_OK && position.QuadPart == 0);
    CHECK(IStream_Read(stream, output, sizeof(output), &done) == S_OK && done == sizeof(output));
    CHECK(lstrcmpA(input, output) == 0);
    CHECK(IStream_Commit(stream, STGC_DEFAULT) == S_OK);
    IStream_Release(stream);
    stream = NULL;
    CHECK(IStorage_OpenStream(storage, L"content", NULL, STGM_READWRITE | STGM_SHARE_EXCLUSIVE,
                              0, &opened) == S_OK);
    CHECK(opened != NULL);
    CHECK(IStream_Seek(opened, zero, STREAM_SEEK_SET, NULL) == S_OK);
    for (unsigned i = 0; i < sizeof(output); ++i) output[i] = 0;
    CHECK(IStream_Read(opened, output, sizeof(output), &done) == S_OK && done == sizeof(output));
    CHECK(lstrcmpA(input, output) == 0);
    IStream_Release(opened);
    IStorage_Release(storage);
    return 42;
}
