LOCAL_PATH := $(call my-dir)
GSTREAMER_PLUGINS := coreelements app typefindfunctions playback autodetect \
  audioconvert audioresample audioparsers audiofx volume opensles \
  videoconvertscale videofilter deinterlace videoparsersbad opengl androidmedia libav \
  soup adaptivedemux2 hls mpegtsdemux isomp4 matroska ogg opus vorbis flac mpg123 \
  subparse assrender pango overlaycomposition
GSTREAMER_EXTRA_DEPS := gstreamer-play-1.0 gstreamer-app-1.0 gstreamer-video-1.0 \
  gstreamer-base-1.0 glib-2.0 gobject-2.0 gio-2.0
G_IO_MODULES := openssl
GSTREAMER_EXTRA_LIBS := -Wl,-z,max-page-size=16384
include $(GSTREAMER_ROOT)/share/gst-android/ndk-build/gstreamer-1.0.mk
