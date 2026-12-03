/* Standalone libmpv startup probe. See README.md for the synthetic input and isolated audio setup. */
#include <mpv/client.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int main(int argc, char **argv)
{
    if (argc != 2) {
        fprintf(stderr, "Usage: %s SYNTHETIC_MP4\n", argv[0]);
        return 1;
    }

    const char *drivers = getenv("JELLYFIN_QA_MPV_AO");
    const char *const options[][2] = {
        {"config", "no"},
        {"load-scripts", "no"},
        {"ao", drivers ? drivers : "pipewire,pulse,alsa"},
        {"audio-fallback-to-null", "yes"},
        {"vo", "null"},
    };
    const char *load[] = {"loadfile", argv[1], NULL};
    const int observe_audio = !getenv("JELLYFIN_QA_UNOBSERVED_AUDIO");

    for (int attempt = 1; attempt <= 150; attempt++) {
        alarm(5);
        fprintf(stderr, "Attempt %d: initialize\n", attempt);
        mpv_handle *player = mpv_create();
        if (!player)
            return 2;
        for (size_t i = 0; i < sizeof(options) / sizeof(options[0]); i++) {
            if (mpv_set_option_string(player, options[i][0], options[i][1]) < 0)
                return 3;
        }
        if (mpv_initialize(player) < 0)
            return 4;
        if (observe_audio && mpv_observe_property(player, 1, "audio-device-list", MPV_FORMAT_NODE) < 0)
            return 5;

        fprintf(stderr, "Attempt %d: loadfile\n", attempt);
        if (mpv_command(player, load) < 0)
            return 6;
        fprintf(stderr, "Attempt %d: wait for file-loaded\n", attempt);
        for (;;) {
            mpv_event_id event = mpv_wait_event(player, 1.0)->event_id;
            if (event == MPV_EVENT_FILE_LOADED)
                break;
            if (event == MPV_EVENT_END_FILE || event == MPV_EVENT_SHUTDOWN)
                return 7;
        }

        double position;
        fprintf(stderr, "Attempt %d: read position\n", attempt);
        mpv_get_property(player, "time-pos", MPV_FORMAT_DOUBLE, &position);
        fprintf(stderr, "Attempt %d: destroy\n", attempt);
        mpv_terminate_destroy(player);
    }
    alarm(0);
    return 0;
}
