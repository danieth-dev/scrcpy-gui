/*
 * linux_pw_shim.c
 * Native PipeWire 0.3 Video/Source (Camera) virtual webcam bridge for Linux.
 *
 * Uses official PipeWire/SPA headers at compile time for exact POD/struct ABI,
 * while resolving ALL libpipewire-0.3.so.0 symbols dynamically via dlopen/dlsym
 * at runtime so scrcpy-gui (.deb / .AppImage) has ZERO hard link dependency on
 * libpipewire-0.3.so.0 and runs cleanly even on older distros without PipeWire.
 *
 * License: Apache-2.0
 */

#define _GNU_SOURCE
#include <dlfcn.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <pipewire/pipewire.h>
#include <spa/buffer/buffer.h>
#include <spa/buffer/meta.h>
#include <spa/param/buffers.h>
#include <spa/param/format-utils.h>
#include <spa/param/props.h>
#include <spa/param/video/format-utils.h>
#include <spa/pod/builder.h>

/* ── Dynamic libpipewire-0.3.so.0 function table ──────────────────────── */

typedef struct {
    void *handle;
    void (*init)(int *argc, char **argv[]);
    struct pw_thread_loop *(*thread_loop_new)(const char *name, const struct spa_dict *props);
    void (*thread_loop_destroy)(struct pw_thread_loop *loop);
    int (*thread_loop_start)(struct pw_thread_loop *loop);
    void (*thread_loop_stop)(struct pw_thread_loop *loop);
    void (*thread_loop_lock)(struct pw_thread_loop *loop);
    void (*thread_loop_unlock)(struct pw_thread_loop *loop);
    struct pw_loop *(*thread_loop_get_loop)(struct pw_thread_loop *loop);
    struct pw_properties *(*properties_new)(const char *key, ...);
    struct pw_stream *(*stream_new_simple)(
        struct pw_loop *loop,
        const char *name,
        struct pw_properties *props,
        const struct pw_stream_events *events,
        void *data);
    void (*stream_destroy)(struct pw_stream *stream);
    int (*stream_connect)(
        struct pw_stream *stream,
        enum pw_direction direction,
        uint32_t target_id,
        enum pw_stream_flags flags,
        const struct spa_pod **params,
        uint32_t n_params);
    int (*stream_disconnect)(struct pw_stream *stream);
    int (*stream_update_params)(
        struct pw_stream *stream,
        const struct spa_pod **params,
        uint32_t n_params);
    struct pw_buffer *(*stream_dequeue_buffer)(struct pw_stream *stream);
    int (*stream_queue_buffer)(struct pw_stream *stream, struct pw_buffer *buffer);
    int (*stream_trigger_process)(struct pw_stream *stream);
} PwDynApi;

static PwDynApi g_pw;
static pthread_once_t g_pw_once = PTHREAD_ONCE_INIT;
static int g_pw_ready = 0;

static void *try_dlopen_pipewire(void) {
    static const char *const kCandidates[] = {
        "libpipewire-0.3.so.0",
        "/usr/lib/x86_64-linux-gnu/libpipewire-0.3.so.0",
        "/lib/x86_64-linux-gnu/libpipewire-0.3.so.0",
        "/usr/lib/aarch64-linux-gnu/libpipewire-0.3.so.0",
        "/lib/aarch64-linux-gnu/libpipewire-0.3.so.0",
        "/usr/lib64/libpipewire-0.3.so.0",
        "/usr/lib/libpipewire-0.3.so.0",
    };
    for (size_t i = 0; i < sizeof(kCandidates) / sizeof(kCandidates[0]); ++i) {
        void *h = dlopen(kCandidates[i], RTLD_LAZY | RTLD_LOCAL);
        if (h != NULL) {
            return h;
        }
    }
    return NULL;
}

#define LOAD_SYM(field, sym_name)                                \
    do {                                                         \
        void *p__ = dlsym(h, sym_name);                          \
        if (p__ == NULL) {                                       \
            dlclose(h);                                          \
            memset(&g_pw, 0, sizeof(g_pw));                      \
            return;                                              \
        }                                                        \
        memcpy(&g_pw.field, &p__, sizeof(p__));                  \
    } while (0)

static void pw_init_once(void) {
    void *h = try_dlopen_pipewire();
    if (h == NULL) {
        return;
    }
    g_pw.handle = h;
    LOAD_SYM(init, "pw_init");
    LOAD_SYM(thread_loop_new, "pw_thread_loop_new");
    LOAD_SYM(thread_loop_destroy, "pw_thread_loop_destroy");
    LOAD_SYM(thread_loop_start, "pw_thread_loop_start");
    LOAD_SYM(thread_loop_stop, "pw_thread_loop_stop");
    LOAD_SYM(thread_loop_lock, "pw_thread_loop_lock");
    LOAD_SYM(thread_loop_unlock, "pw_thread_loop_unlock");
    LOAD_SYM(thread_loop_get_loop, "pw_thread_loop_get_loop");
    LOAD_SYM(properties_new, "pw_properties_new");
    LOAD_SYM(stream_new_simple, "pw_stream_new_simple");
    LOAD_SYM(stream_destroy, "pw_stream_destroy");
    LOAD_SYM(stream_connect, "pw_stream_connect");
    LOAD_SYM(stream_disconnect, "pw_stream_disconnect");
    LOAD_SYM(stream_update_params, "pw_stream_update_params");
    LOAD_SYM(stream_dequeue_buffer, "pw_stream_dequeue_buffer");
    LOAD_SYM(stream_queue_buffer, "pw_stream_queue_buffer");
    LOAD_SYM(stream_trigger_process, "pw_stream_trigger_process");

    g_pw.init(NULL, NULL);
    g_pw_ready = 1;
}

#undef LOAD_SYM

int scrcpy_pw_has_runtime(void) {
    pthread_once(&g_pw_once, pw_init_once);
    return g_pw_ready;
}

/* ── NV12 helpers & fallback BGRx converter ───────────────────────────── */

static inline size_t nv12_byte_len(uint32_t w, uint32_t h) {
    size_t y_bytes = (size_t)w * (size_t)h;
    size_t uv_w = ((size_t)w + 1u) & ~(size_t)1u;
    size_t uv_h = ((size_t)h + 1u) / 2u;
    return y_bytes + uv_w * uv_h;
}

static inline uint8_t clamp_u8(int v) {
    return (uint8_t)(v < 0 ? 0 : (v > 255 ? 255 : v));
}

static void fill_idle_nv12(uint8_t *dst, uint32_t w, uint32_t h) {
    size_t y_bytes = (size_t)w * (size_t)h;
    size_t uv_w = ((size_t)w + 1u) & ~(size_t)1u;
    size_t uv_h = ((size_t)h + 1u) / 2u;
    memset(dst, 28, y_bytes);
    uint8_t *uv = dst + y_bytes;
    for (size_t r = 0; r < uv_h; ++r) {
        uint8_t *row = uv + r * uv_w;
        for (size_t x = 0; x + 1u < uv_w; x += 2u) {
            row[x] = 126;
            row[x + 1u] = 121;
        }
    }
}

static void fill_idle_bgrx(uint8_t *dst, uint32_t w, uint32_t h) {
    size_t count = (size_t)w * (size_t)h;
    uint32_t *px = (uint32_t *)dst;
    for (size_t i = 0; i < count; ++i) {
        px[i] = 0xFF0B1512u;
    }
}

static void scale_copy_nv12(
    const uint8_t *src, uint32_t sw, uint32_t sh,
    uint8_t *dst, uint32_t dw, uint32_t dh) {
    if (sw == dw && sh == dh) {
        memcpy(dst, src, nv12_byte_len(dw, dh));
        return;
    }
    const uint8_t *src_y = src;
    const uint8_t *src_uv = src + (size_t)sw * (size_t)sh;
    size_t src_uv_w = ((size_t)sw + 1u) & ~(size_t)1u;
    size_t src_uv_h = ((size_t)sh + 1u) / 2u;

    uint8_t *dst_y = dst;
    uint8_t *dst_uv = dst + (size_t)dw * (size_t)dh;
    size_t dst_uv_w = ((size_t)dw + 1u) & ~(size_t)1u;
    size_t dst_uv_h = ((size_t)dh + 1u) / 2u;

    for (uint32_t y = 0; y < dh; ++y) {
        uint32_t sy = (uint32_t)(((uint64_t)y * sh) / dh);
        const uint8_t *sr = src_y + (size_t)sy * sw;
        uint8_t *dr = dst_y + (size_t)y * dw;
        for (uint32_t x = 0; x < dw; ++x) {
            uint32_t sx = (uint32_t)(((uint64_t)x * sw) / dw);
            dr[x] = sr[sx];
        }
    }
    for (size_t y = 0; y < dst_uv_h; ++y) {
        size_t sy = (y * src_uv_h) / (dst_uv_h ? dst_uv_h : 1u);
        const uint8_t *sr = src_uv + sy * src_uv_w;
        uint8_t *dr = dst_uv + y * dst_uv_w;
        size_t dst_cw = dst_uv_w / 2u;
        size_t src_cw = src_uv_w / 2u;
        for (size_t x = 0; x < dst_cw; ++x) {
            size_t sx = ((x * src_cw) / (dst_cw ? dst_cw : 1u)) * 2u;
            dr[x * 2u] = sr[sx];
            dr[x * 2u + 1u] = sr[sx + 1u];
        }
    }
}

static void convert_nv12_to_bgrx(
    const uint8_t *src, uint32_t sw, uint32_t sh, uint32_t color_flags,
    uint8_t *dst, uint32_t dw, uint32_t dh) {
    const uint8_t *src_y = src;
    const uint8_t *src_uv = src + (size_t)sw * (size_t)sh;
    size_t src_uv_w = ((size_t)sw + 1u) & ~(size_t)1u;
    bool full = (color_flags & 1u) != 0u;
    bool bt709 = (color_flags & 2u) != 0u;

    int cY = full ? 256 : 298;
    int yOff = full ? 0 : 16;
    int cRV = bt709 ? (full ? 403 : 459) : (full ? 359 : 409);
    int cGU = bt709 ? (full ? 48 : 55) : (full ? 88 : 100);
    int cGV = bt709 ? (full ? 120 : 136) : (full ? 183 : 208);
    int cBU = bt709 ? (full ? 475 : 541) : (full ? 454 : 516);

    for (uint32_t y = 0; y < dh; ++y) {
        uint32_t sy = (sh == dh) ? y : (uint32_t)(((uint64_t)y * sh) / dh);
        const uint8_t *yr = src_y + (size_t)sy * sw;
        const uint8_t *uvr = src_uv + (size_t)(sy >> 1) * src_uv_w;
        uint8_t *dr = dst + (size_t)y * dw * 4u;
        for (uint32_t x = 0; x < dw; ++x) {
            uint32_t sx = (sw == dw) ? x : (uint32_t)(((uint64_t)x * sw) / dw);
            int yy = ((int)yr[sx] - yOff);
            if (yy < 0) yy = 0;
            yy = yy * cY + 128;
            size_t uvi = (size_t)(sx & ~1u);
            int uu = (int)uvr[uvi] - 128;
            int vv = (int)uvr[uvi + 1u] - 128;
            uint8_t *dp = dr + (size_t)x * 4u;
            dp[0] = clamp_u8((yy + cBU * uu) >> 8);
            dp[1] = clamp_u8((yy - cGU * uu - cGV * vv) >> 8);
            dp[2] = clamp_u8((yy + cRV * vv) >> 8);
            dp[3] = 255;
        }
    }
}

/* ── PipeWire Virtual Camera Stream ───────────────────────────────────── */

typedef struct ScrcpyPwStream {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;

    uint32_t advertised_w;
    uint32_t advertised_h;
    uint32_t advertised_fps;

    struct spa_video_info_raw negotiated;
    bool has_negotiated;
    uint64_t seq;

    pthread_mutex_t frame_mtx;
    uint8_t *latest_nv12;
    size_t latest_cap;
    size_t latest_len;
    uint32_t frame_w;
    uint32_t frame_h;
    uint32_t color_flags;

    atomic_int streaming;
    atomic_int failed;
} ScrcpyPwStream;

static const struct spa_pod *build_enum_format(
    struct spa_pod_builder *b, uint32_t w, uint32_t h, uint32_t fps) {
    struct spa_rectangle rect = SPA_RECTANGLE(w, h);
    struct spa_fraction def_fps = SPA_FRACTION(fps > 0 ? fps : 30u, 1u);
    struct spa_fraction min_fps = SPA_FRACTION(1u, 1u);
    struct spa_fraction max_fps = SPA_FRACTION(60u, 1u);
    return (const struct spa_pod *)spa_pod_builder_add_object(
        b,
        SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType,       SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype,    SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format,    SPA_POD_CHOICE_ENUM_Id(3,
                                        SPA_VIDEO_FORMAT_NV12,
                                        SPA_VIDEO_FORMAT_NV12,
                                        SPA_VIDEO_FORMAT_BGRx),
        SPA_FORMAT_VIDEO_size,      SPA_POD_Rectangle(&rect),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_CHOICE_RANGE_Fraction(&def_fps, &min_fps, &max_fps));
}

static void on_state_changed(
    void *userdata,
    enum pw_stream_state old_state,
    enum pw_stream_state state,
    const char *error) {
    ScrcpyPwStream *s = (ScrcpyPwStream *)userdata;
    if (state == PW_STREAM_STATE_STREAMING) {
        atomic_store(&s->streaming, 1);
    } else if (state == PW_STREAM_STATE_ERROR) {
        atomic_store(&s->streaming, 0);
        atomic_store(&s->failed, 1);
    } else {
        atomic_store(&s->streaming, 0);
    }
}

static void on_param_changed(void *userdata, uint32_t id, const struct spa_pod *param) {
    ScrcpyPwStream *s = (ScrcpyPwStream *)userdata;
    if (param == NULL || id != SPA_PARAM_Format) {
        return;
    }

    uint32_t media_type = 0, media_subtype = 0;
    if (spa_format_parse(param, &media_type, &media_subtype) < 0) {
        return;
    }
    if (media_type != SPA_MEDIA_TYPE_video || media_subtype != SPA_MEDIA_SUBTYPE_raw) {
        return;
    }

    struct spa_video_info_raw info;
    memset(&info, 0, sizeof(info));
    if (spa_format_video_raw_parse(param, &info) < 0) {
        return;
    }
    if (info.size.width == 0 || info.size.height == 0) {
        return;
    }

    s->negotiated = info;
    s->has_negotiated = true;

    uint32_t stride = 0;
    size_t buf_size = 0;
    if (info.format == SPA_VIDEO_FORMAT_NV12) {
        stride = info.size.width;
        buf_size = nv12_byte_len(info.size.width, info.size.height);
    } else {
        stride = info.size.width * 4u;
        buf_size = (size_t)stride * (size_t)info.size.height;
    }

    uint8_t pod_buf[1024];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(pod_buf, sizeof(pod_buf));
    const struct spa_pod *params[2];
    params[0] = (const struct spa_pod *)spa_pod_builder_add_object(
        &b,
        SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers,  SPA_POD_CHOICE_RANGE_Int(4, 2, 16),
        SPA_PARAM_BUFFERS_blocks,   SPA_POD_Int(1),
        SPA_PARAM_BUFFERS_size,     SPA_POD_Int((int32_t)buf_size),
        SPA_PARAM_BUFFERS_stride,   SPA_POD_Int((int32_t)stride),
        SPA_PARAM_BUFFERS_align,    SPA_POD_Int(16),
        SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int((1 << SPA_DATA_MemFd) | (1 << SPA_DATA_MemPtr)));
    params[1] = (const struct spa_pod *)spa_pod_builder_add_object(
        &b,
        SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
        SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Header),
        SPA_PARAM_META_size, SPA_POD_Int((int32_t)sizeof(struct spa_meta_header)));

    g_pw.stream_update_params(s->stream, params, 2);
}

static void on_process(void *userdata) {
    ScrcpyPwStream *s = (ScrcpyPwStream *)userdata;
    struct pw_buffer *b = g_pw.stream_dequeue_buffer(s->stream);
    if (b == NULL) {
        return;
    }

    struct spa_buffer *buf = b->buffer;
    struct spa_data *d = &buf->datas[0];
    if (d->data == NULL || !s->has_negotiated) {
        g_pw.stream_queue_buffer(s->stream, b);
        return;
    }

    uint32_t dw = s->negotiated.size.width;
    uint32_t dh = s->negotiated.size.height;
    bool is_nv12 = (s->negotiated.format == SPA_VIDEO_FORMAT_NV12);
    uint32_t stride = is_nv12 ? dw : (dw * 4u);
    size_t need = is_nv12 ? nv12_byte_len(dw, dh) : ((size_t)stride * (size_t)dh);

    if (d->maxsize < need) {
        d->chunk->offset = 0;
        d->chunk->size = 0;
        d->chunk->stride = (int32_t)stride;
        g_pw.stream_queue_buffer(s->stream, b);
        return;
    }

    pthread_mutex_lock(&s->frame_mtx);
    bool have_frame = (s->latest_nv12 != NULL && s->frame_w > 0 && s->frame_h > 0 &&
                       s->latest_len >= nv12_byte_len(s->frame_w, s->frame_h));
    if (have_frame) {
        if (is_nv12) {
            scale_copy_nv12(s->latest_nv12, s->frame_w, s->frame_h, (uint8_t *)d->data, dw, dh);
        } else {
            convert_nv12_to_bgrx(
                s->latest_nv12, s->frame_w, s->frame_h, s->color_flags,
                (uint8_t *)d->data, dw, dh);
        }
    } else {
        if (is_nv12) {
            fill_idle_nv12((uint8_t *)d->data, dw, dh);
        } else {
            fill_idle_bgrx((uint8_t *)d->data, dw, dh);
        }
    }
    pthread_mutex_unlock(&s->frame_mtx);

    d->chunk->offset = 0;
    d->chunk->size = (uint32_t)need;
    d->chunk->stride = (int32_t)stride;

    struct spa_meta_header *hdr = (struct spa_meta_header *)spa_buffer_find_meta_data(
        buf, SPA_META_Header, sizeof(*hdr));
    if (hdr != NULL) {
        struct timespec ts;
        clock_gettime(CLOCK_MONOTONIC, &ts);
        hdr->pts = (int64_t)ts.tv_sec * 1000000000LL + (int64_t)ts.tv_nsec;
        hdr->dts_offset = 0;
        hdr->flags = 0;
        hdr->seq = s->seq++;
    }

    g_pw.stream_queue_buffer(s->stream, b);
}

static const struct pw_stream_events g_stream_events = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = on_state_changed,
    .param_changed = on_param_changed,
    .process = on_process,
};

ScrcpyPwStream *scrcpy_pw_create(
    const char *node_name,
    const char *description,
    uint32_t width,
    uint32_t height,
    uint32_t fps) {
    if (!scrcpy_pw_has_runtime()) {
        return NULL;
    }

    ScrcpyPwStream *s = (ScrcpyPwStream *)calloc(1, sizeof(ScrcpyPwStream));
    if (s == NULL) {
        return NULL;
    }
    pthread_mutex_init(&s->frame_mtx, NULL);
    atomic_init(&s->streaming, 0);
    atomic_init(&s->failed, 0);
    s->advertised_w = width > 0 ? width : 1280u;
    s->advertised_h = height > 0 ? height : 720u;
    s->advertised_fps = fps > 0 ? fps : 30u;

    s->loop = g_pw.thread_loop_new("scrcpy-pw-cam", NULL);
    if (s->loop == NULL) {
        pthread_mutex_destroy(&s->frame_mtx);
        free(s);
        return NULL;
    }

    struct pw_properties *props = g_pw.properties_new(
        PW_KEY_MEDIA_TYPE, "Video",
        PW_KEY_MEDIA_CATEGORY, "Source",
        PW_KEY_MEDIA_ROLE, "Camera",
        PW_KEY_MEDIA_CLASS, "Video/Source",
        PW_KEY_NODE_NAME, node_name ? node_name : "scrcpy-camera",
        PW_KEY_NODE_DESCRIPTION, description ? description : "scrcpy Camera",
        PW_KEY_APP_NAME, "scrcpy GUI",
        PW_KEY_NODE_DRIVER, "true",
        NULL);

    s->stream = g_pw.stream_new_simple(
        g_pw.thread_loop_get_loop(s->loop),
        description ? description : "scrcpy Camera",
        props,
        &g_stream_events,
        s);
    if (s->stream == NULL) {
        g_pw.thread_loop_destroy(s->loop);
        pthread_mutex_destroy(&s->frame_mtx);
        free(s);
        return NULL;
    }

    uint8_t pod_buf[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(pod_buf, sizeof(pod_buf));
    const struct spa_pod *params[1];
    params[0] = build_enum_format(&b, s->advertised_w, s->advertised_h, s->advertised_fps);

    int rc = g_pw.stream_connect(
        s->stream,
        PW_DIRECTION_OUTPUT,
        PW_ID_ANY,
        (enum pw_stream_flags)(PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_MAP_BUFFERS),
        params,
        1);
    if (rc < 0) {
        g_pw.stream_destroy(s->stream);
        g_pw.thread_loop_destroy(s->loop);
        pthread_mutex_destroy(&s->frame_mtx);
        free(s);
        return NULL;
    }

    if (g_pw.thread_loop_start(s->loop) < 0) {
        g_pw.stream_disconnect(s->stream);
        g_pw.stream_destroy(s->stream);
        g_pw.thread_loop_destroy(s->loop);
        pthread_mutex_destroy(&s->frame_mtx);
        free(s);
        return NULL;
    }

    return s;
}

int scrcpy_pw_push_nv12(
    ScrcpyPwStream *s,
    const uint8_t *nv12,
    size_t len,
    uint32_t width,
    uint32_t height,
    uint32_t color_flags) {
    if (s == NULL || nv12 == NULL || width == 0 || height == 0) {
        return -1;
    }
    size_t need = nv12_byte_len(width, height);
    if (len < need) {
        return -1;
    }

    pthread_mutex_lock(&s->frame_mtx);
    if (s->latest_cap < need) {
        uint8_t *grown = (uint8_t *)realloc(s->latest_nv12, need);
        if (grown == NULL) {
            pthread_mutex_unlock(&s->frame_mtx);
            return -1;
        }
        s->latest_nv12 = grown;
        s->latest_cap = need;
    }
    memcpy(s->latest_nv12, nv12, need);
    s->latest_len = need;
    s->frame_w = width;
    s->frame_h = height;
    s->color_flags = color_flags;
    pthread_mutex_unlock(&s->frame_mtx);

    /* If stream resolution changed (e.g. horizontal <-> vertical), renegotiate cleanly. */
    if (width != s->advertised_w || height != s->advertised_h) {
        g_pw.thread_loop_lock(s->loop);
        s->advertised_w = width;
        s->advertised_h = height;
        uint8_t pod_buf[512];
        struct spa_pod_builder b = SPA_POD_BUILDER_INIT(pod_buf, sizeof(pod_buf));
        const struct spa_pod *params[1];
        params[0] = build_enum_format(&b, width, height, s->advertised_fps);
        g_pw.stream_update_params(s->stream, params, 1);
        g_pw.thread_loop_unlock(s->loop);
    }

    if (atomic_load(&s->streaming) != 0) {
        g_pw.stream_trigger_process(s->stream);
    }
    return 0;
}

int scrcpy_pw_is_streaming(const ScrcpyPwStream *s) {
    return (s != NULL && atomic_load(&s->streaming) != 0) ? 1 : 0;
}

int scrcpy_pw_is_failed(const ScrcpyPwStream *s) {
    return (s != NULL && atomic_load(&s->failed) != 0) ? 1 : 0;
}

void scrcpy_pw_destroy(ScrcpyPwStream *s) {
    if (s == NULL) {
        return;
    }
    if (s->loop != NULL) {
        g_pw.thread_loop_stop(s->loop);
    }
    if (s->stream != NULL) {
        g_pw.stream_disconnect(s->stream);
        g_pw.stream_destroy(s->stream);
    }
    if (s->loop != NULL) {
        g_pw.thread_loop_destroy(s->loop);
    }
    pthread_mutex_destroy(&s->frame_mtx);
    free(s->latest_nv12);
    free(s);
}
