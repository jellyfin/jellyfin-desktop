#ifndef EGLFSVIDEOPLANE_H
#define EGLFSVIDEOPLANE_H

// Video on its own KMS plane under eglfs: the display controller scans out decoded frames directly instead of the GPU drawing them.
// main() calls configure() before QApplication exists, when the eglfs_video_plane setting is on; it sets up Qt's eglfs_kms so the UI sits on a transparent overlay plane,
// and enabled() then tells MpvVideoItem to select mpv's drmprime-overlay interop, which puts video on the primary plane below it.
// Planes do no tone mapping, so the device profile then asks the server for SDR.
namespace EglfsVideoPlane
{
  void configure();
  bool enabled();
}

#endif // EGLFSVIDEOPLANE_H
