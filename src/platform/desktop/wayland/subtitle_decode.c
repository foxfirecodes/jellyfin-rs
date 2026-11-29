#include <ass/ass.h>
#include <errno.h>
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/mem.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef int (*Emit)(void *, int64_t, int64_t, int, int, int, int, int, int, const uint8_t *);

typedef struct {
    ASS_Library *library;
    ASS_Renderer *renderer;
    ASS_Track *track;
} Styled;

void jf_ass_free(Styled *styled) {
    if (styled == NULL) return;
    if (styled->track) ass_free_track(styled->track);
    if (styled->renderer) ass_renderer_done(styled->renderer);
    if (styled->library) ass_library_done(styled->library);
    free(styled);
}

Styled *jf_ass_new(char *script, size_t size) {
    Styled *styled = calloc(1, sizeof(*styled));
    if (styled == NULL) return NULL;
    styled->library = ass_library_init();
    if (styled->library == NULL) goto fail;
    styled->track = ass_read_memory(styled->library, script, size, NULL);
    styled->renderer = ass_renderer_init(styled->library);
    if (!styled->track || !styled->renderer) goto fail;
    ass_set_fonts(styled->renderer, NULL, "sans-serif", ASS_FONTPROVIDER_AUTODETECT, NULL, 1);
    return styled;
fail:
    jf_ass_free(styled);
    return NULL;
}

static int valid_image(int width, int height) {
    return width > 0 && height > 0 && width <= 8192 && height <= 8192
        && (int64_t)width * height <= 8192 * 4096;
}

int jf_ass_render(Styled *styled, int width, int height, int64_t millis, Emit emit, void *out) {
    int changed = 0;
    ass_set_frame_size(styled->renderer, width, height);
    ASS_Image *image = ass_render_frame(styled->renderer, styled->track, millis, &changed);
    if (!changed) return 0;
    if (emit(out, millis, 0, width, height, 0, 0, 0, 0, NULL)) return -1;
    for (; image != NULL; image = image->next) {
        if (!valid_image(image->w, image->h) || image->stride < image->w || !image->bitmap) continue;
        uint8_t *pixels = av_malloc_array((size_t)image->w * image->h, 4);
        if (pixels == NULL) return -1;
        for (int y = 0; y < image->h; y++) {
            for (int x = 0; x < image->w; x++) {
                uint8_t *pixel = pixels + 4 * ((size_t)y * image->w + x);
                pixel[0] = image->color >> 24;
                pixel[1] = image->color >> 16;
                pixel[2] = image->color >> 8;
                pixel[3] = (255 - (image->color & 255)) * image->bitmap[(size_t)y * image->stride + x] / 255;
            }
        }
        int result = emit(out, millis, 0, width, height,
                          image->dst_x, image->dst_y, image->w, image->h, pixels);
        av_free(pixels);
        if (result) return -1;
    }
    return 1;
}

typedef struct {
    const uint8_t *bytes;
    int64_t size;
    int64_t pos;
} Input;

static int read_bytes(void *context, uint8_t *target, int size) {
    Input *input = context;
    if (input->pos == input->size) return AVERROR_EOF;
    if (size > input->size - input->pos) size = input->size - input->pos;
    memcpy(target, input->bytes + input->pos, size);
    input->pos += size;
    return size;
}

static int64_t seek_bytes(void *context, int64_t offset, int mode) {
    Input *input = context;
    if (mode == AVSEEK_SIZE) return input->size;
    mode &= ~AVSEEK_FORCE;
    if (mode != SEEK_SET && mode != SEEK_CUR && mode != SEEK_END) return AVERROR(EINVAL);
    int64_t base = mode == SEEK_SET ? 0 : mode == SEEK_CUR ? input->pos : input->size;
    if (offset < -base || offset > input->size - base) return AVERROR(EINVAL);
    input->pos = base + offset;
    return input->pos;
}

static int emit_rect(AVSubtitleRect *rect, AVCodecContext *codec,
                     int64_t start, int64_t end, Emit emit, void *out) {
    if (rect->type != SUBTITLE_BITMAP || !valid_image(rect->w, rect->h)
        || rect->linesize[0] < rect->w || !rect->data[0] || !rect->data[1]
        || rect->nb_colors <= 0 || rect->nb_colors > 256)
        return 0;
    uint8_t *pixels = av_malloc_array((size_t)rect->w * rect->h, 4);
    if (!pixels) return -1;
    const uint32_t *palette = (const uint32_t *)rect->data[1];
    for (int y = 0; y < rect->h; y++) {
        for (int x = 0; x < rect->w; x++) {
            int index = rect->data[0][(size_t)y * rect->linesize[0] + x];
            uint32_t color = index < rect->nb_colors ? palette[index] : 0;
            uint8_t *pixel = pixels + 4 * ((size_t)y * rect->w + x);
            pixel[0] = color >> 16;
            pixel[1] = color >> 8;
            pixel[2] = color;
            pixel[3] = color >> 24;
        }
    }
    int result = emit(out, start, end, codec->width, codec->height,
                      rect->x, rect->y, rect->w, rect->h, pixels);
    av_free(pixels);
    return result;
}

int jf_bitmap_decode(const uint8_t *bytes, size_t size, int sup, Emit emit, void *out) {
    Input input = {bytes, size, 0};
    const AVInputFormat *demuxer = av_find_input_format(sup ? "sup" : "matroska");
    AVFormatContext *format = avformat_alloc_context();
    AVCodecContext *codec = NULL;
    AVPacket *packet = NULL;
    AVIOContext *io = NULL;
    uint8_t *buffer = av_malloc(32768);
    int result = -1;
    if (!demuxer || !format || !buffer) goto finish;
    io = avio_alloc_context(buffer, 32768, 0, &input, read_bytes, NULL, seek_bytes);
    if (!io) goto finish;
    buffer = NULL;
    format->pb = io;
    format->flags |= AVFMT_FLAG_CUSTOM_IO;
    if (avformat_open_input(&format, NULL, demuxer, NULL) < 0) goto finish;
    if (avformat_find_stream_info(format, NULL) < 0) goto finish;
    const AVCodec *decoder = NULL;
    int index = av_find_best_stream(format, AVMEDIA_TYPE_SUBTITLE, -1, -1, &decoder, 0);
    if (index < 0 || !decoder) goto finish;
    AVStream *stream = format->streams[index];
    codec = avcodec_alloc_context3(decoder);
    packet = av_packet_alloc();
    if (!codec || !packet || avcodec_parameters_to_context(codec, stream->codecpar) < 0) goto finish;
    codec->pkt_timebase = stream->time_base;
    if (avcodec_open2(codec, decoder, NULL) < 0) goto finish;
    const AVRational milliseconds = {1, 1000};
    int read_result;
    while ((read_result = av_read_frame(format, packet)) >= 0) {
        if (packet->stream_index == index) {
            AVSubtitle subtitle = {0};
            int got = 0;
            int decoded = avcodec_decode_subtitle2(codec, &subtitle, &got, packet);
            int failed = 0;
            if (decoded >= 0 && got && packet->pts != AV_NOPTS_VALUE) {
                int64_t base = av_rescale_q(packet->pts, stream->time_base, milliseconds);
                int64_t start = base + subtitle.start_display_time;
                int64_t end = subtitle.end_display_time == UINT32_MAX
                    || subtitle.end_display_time <= subtitle.start_display_time
                    ? INT64_MAX : base + subtitle.end_display_time;
                failed = emit(out, start, end, codec->width, codec->height, 0, 0, 0, 0, NULL);
                for (unsigned i = 0; i < subtitle.num_rects && !failed; i++)
                    failed = emit_rect(subtitle.rects[i], codec, start, end, emit, out);
            }
            avsubtitle_free(&subtitle);
            if (failed || decoded < 0) goto finish;
        }
        av_packet_unref(packet);
    }
    result = read_result == AVERROR_EOF ? 0 : -1;
finish:
    av_packet_free(&packet);
    avcodec_free_context(&codec);
    avformat_close_input(&format);
    if (io) av_freep(&io->buffer);
    avio_context_free(&io);
    av_free(buffer);
    return result;
}
