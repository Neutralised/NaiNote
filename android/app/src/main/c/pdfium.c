#include <android/bitmap.h>
#include <errno.h>
#include <jni.h>
#include <stdlib.h>
#include <unistd.h>
#include <fpdf_annot.h>
#include <fpdf_edit.h>
#include <fpdf_doc.h>
#include <fpdf_formfill.h>

#define JNI(name) JNICALL Java_app_nainote_feature_reader_Pdfium_##name

// Kotlin serializes all PDFium calls and keeps the read-only fd alive through close().
typedef struct {
    FPDF_FILEACCESS file;
    FPDF_DOCUMENT document;
    FPDF_FORMFILLINFO callbacks;
    FPDF_FORMHANDLE forms;
    FPDF_PAGE page;
} Reader;

static int read_block(void *param, unsigned long offset, unsigned char *dst, unsigned long size) {
    while (size) {
        ssize_t n = pread((intptr_t)param, dst, size, offset);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return 0;
        offset += n;
        dst += n;
        size -= n;
    }
    return 1;
}

static void fail(JNIEnv *env, const char *message) {
    (*env)->ThrowNew(env, (*env)->FindClass(env, "java/io/IOException"), message);
}

JNIEXPORT void JNI(init)(JNIEnv *env, jobject self) {
    FPDF_InitLibrary();
}

JNIEXPORT jlong JNI(open)(JNIEnv *env, jobject self, jint fd, jint length) {
    Reader *r = calloc(1, sizeof(*r));
    if (!r) {
        fail(env, "Cannot allocate PDF reader");
        return 0;
    }
    r->file = (FPDF_FILEACCESS){length, read_block, (void *)(intptr_t)fd};
    r->document = FPDF_LoadCustomDocument(&r->file, NULL);
    if (!r->document) {
        free(r);
        if (FPDF_GetLastError() == FPDF_ERR_PASSWORD)
            (*env)->ThrowNew(env, (*env)->FindClass(env, "java/lang/SecurityException"), "Password required");
        else fail(env, "Cannot open PDF");
        return 0;
    }
    r->callbacks.version = 1;
    r->forms = FPDFDOC_InitFormFillEnvironment(r->document, &r->callbacks);
    if (!r->forms) {
        FPDF_CloseDocument(r->document);
        free(r);
        fail(env, "Cannot initialize PDF forms");
        return 0;
    }
    return (intptr_t)r;
}

JNIEXPORT jint JNI(count)(JNIEnv *env, jobject self, jlong handle) {
    Reader *r = (Reader *)(intptr_t)handle;
    return FPDF_GetPageCount(r->document);
}

JNIEXPORT void JNI(close)(JNIEnv *env, jobject self, jlong handle) {
    Reader *r = (Reader *)(intptr_t)handle;
    FPDFDOC_ExitFormFillEnvironment(r->forms);
    FPDF_CloseDocument(r->document);
    free(r);
}

// Check before PDFium synthesizes default appearances. Links often have no visible AP.
static int missing_appearance(FPDF_PAGE page) {
    int count = FPDFPage_GetAnnotCount(page);
    for (int i = 0; i < count; ++i) {
        FPDF_ANNOTATION a = FPDFPage_GetAnnot(page, i);
        if (!a) return 1;
        int type = FPDFAnnot_GetSubtype(a);
        int hidden = FPDF_ANNOT_FLAG_HIDDEN | FPDF_ANNOT_FLAG_NOVIEW | FPDF_ANNOT_FLAG_INVISIBLE;
        int missing = type != FPDF_ANNOT_LINK && type != FPDF_ANNOT_POPUP &&
            !(FPDFAnnot_GetFlags(a) & hidden) &&
            FPDFAnnot_GetAP(a, FPDF_ANNOT_APPEARANCEMODE_NORMAL, NULL, 0) <= 2;
        FPDFPage_CloseAnnot(a);
        if (missing) return 1;
    }
    return 0;
}

JNIEXPORT void JNI(load)(JNIEnv *env, jobject self, jlong handle, jint index, jfloatArray geometry) {
    Reader *r = (Reader *)(intptr_t)handle;
    r->page = FPDF_LoadPage(r->document, index);
    FS_RECTF box;
    if (!r->page || !FPDF_GetPageBoundingBox(r->page, &box)) {
        if (r->page) FPDF_ClosePage(r->page);
        r->page = NULL;
        fail(env, "Cannot read PDF page");
        return;
    }
    jfloat values[] = {FPDF_GetPageWidthF(r->page), FPDF_GetPageHeightF(r->page),
        box.left, box.bottom, box.right, box.top, FPDFPage_GetRotation(r->page) * 90,
        missing_appearance(r->page)};
    (*env)->SetFloatArrayRegion(env, geometry, 0, 8, values);
    FORM_OnAfterLoadPage(r->page, r->forms);
}

JNIEXPORT void JNI(unload)(JNIEnv *env, jobject self, jlong handle) {
    Reader *r = (Reader *)(intptr_t)handle;
    FORM_OnBeforeClosePage(r->page, r->forms);
    FPDF_ClosePage(r->page);
    r->page = NULL;
}

JNIEXPORT void JNI(draw)(JNIEnv *env, jobject self, jlong handle, jobject bitmap,
                         jint x, jint y, jint width, jint height, jint rotation) {
    Reader *r = (Reader *)(intptr_t)handle;
    AndroidBitmapInfo info;
    void *pixels;
    if (AndroidBitmap_getInfo(env, bitmap, &info) != ANDROID_BITMAP_RESULT_SUCCESS ||
        info.format != ANDROID_BITMAP_FORMAT_RGBA_8888 ||
        AndroidBitmap_lockPixels(env, bitmap, &pixels) != ANDROID_BITMAP_RESULT_SUCCESS) {
        fail(env, "Cannot lock PDF bitmap");
        return;
    }
    FPDF_BITMAP target = FPDFBitmap_CreateEx(info.width, info.height, FPDFBitmap_BGRA, pixels, info.stride);
    if (target) {
        // PDFium clips to the actual bitmap, even when the full zoomed page is much larger.
        FPDF_RenderPageBitmap(target, r->page, x, y, width, height, rotation, FPDF_REVERSE_BYTE_ORDER | FPDF_ANNOT);
        FPDF_FFLDraw(r->forms, target, r->page, x, y, width, height, rotation, FPDF_REVERSE_BYTE_ORDER);
        FPDFBitmap_Destroy(target);
    }
    AndroidBitmap_unlockPixels(env, bitmap);
    if (!target) fail(env, "Cannot allocate PDF bitmap");
}

// Return a source page index, or -1 with an optional URI. Never execute PDF actions.
JNIEXPORT jint JNI(link)(JNIEnv *env, jobject self, jlong handle, jint x, jint y,
                          jint rotation, jbyteArray uri) {
    Reader *r = (Reader *)(intptr_t)handle;
    double px, py;
    if (!FPDF_DeviceToPage(r->page, 0, 0, 1000000, 1000000, rotation, x, y, &px, &py)) return -1;
    FPDF_LINK link = FPDFLink_GetLinkAtPoint(r->page, px, py);
    if (!link) return -1;
    FPDF_ANNOTATION annotation = FPDFLink_GetAnnot(r->page, link);
    if (!annotation) return -1;
    int flags = FPDFAnnot_GetFlags(annotation);
    FPDFPage_CloseAnnot(annotation);
    if (flags & (FPDF_ANNOT_FLAG_HIDDEN | FPDF_ANNOT_FLAG_NOVIEW | FPDF_ANNOT_FLAG_INVISIBLE)) return -1;
    FPDF_DEST dest = FPDFLink_GetDest(r->document, link);
    FPDF_ACTION action = FPDFLink_GetAction(link);
    if (dest) return FPDFDest_GetDestPageIndex(r->document, dest);
    if (!action) return -1;
    if (FPDFAction_GetType(action) == PDFACTION_GOTO) {
        dest = FPDFAction_GetDest(r->document, action);
        if (dest) return FPDFDest_GetDestPageIndex(r->document, dest);
    } else if (FPDFAction_GetType(action) == PDFACTION_URI) {
        char data[4096];
        unsigned long size = FPDFAction_GetURIPath(r->document, action, data, sizeof(data));
        if (size > 1 && size <= sizeof(data))
            (*env)->SetByteArrayRegion(env, uri, 0, size - 1, (const jbyte *)data);
    }
    return -1;
}
