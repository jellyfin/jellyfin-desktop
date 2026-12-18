#include "EglfsVideoPlane.h"

#ifdef USE_EGLFS_VIDEO_PLANE

#include <QDebug>
#include <QDir>
#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QSet>

#include <fcntl.h>
#include <unistd.h>

#include <drm_fourcc.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

namespace
{
bool s_enabled = false;

// Qt's eglfs_kms names outputs this way (qkmsdevice.cpp), and its config file matches outputs by that name.
const char *const connectorTypeNames[] = {"None", "VGA", "DVI", "DVI", "DVI", "Composite", "TV", "LVDS", "CTV",
                                          "DIN", "DP", "HDMI", "HDMI", "TV", "eDP", "Virtual", "DSI"};

QString connectorName(const drmModeConnector *connector)
{
  const char *type = connector->connector_type < std::size(connectorTypeNames) ? connectorTypeNames[connector->connector_type] : "UNKNOWN";
  return QString("%1%2").arg(type).arg(connector->connector_type_id);
}

struct Output
{
  QString name;
  bool connected;
  uint32_t crtcId;
};

QList<Output> outputs(int fd)
{
  QList<Output> list;
  drmModeRes *resources = drmModeGetResources(fd);
  if (!resources)
    return list;

  for (int i = 0; i < resources->count_connectors; ++i)
  {
    drmModeConnector *connector = drmModeGetConnector(fd, resources->connectors[i]);
    if (!connector)
      continue;
    drmModeEncoder *encoder = connector->encoder_id ? drmModeGetEncoder(fd, connector->encoder_id) : nullptr;
    list << Output{connectorName(connector), connector->connection == DRM_MODE_CONNECTED, encoder ? encoder->crtc_id : 0};
    drmModeFreeEncoder(encoder);
    drmModeFreeConnector(connector);
  }
  drmModeFreeResources(resources);
  return list;
}

QSet<uint32_t> connectedCrtcs(const QList<Output> &list)
{
  QSet<uint32_t> crtcs;
  for (const Output &output : list)
    if (output.connected && output.crtcId)
      crtcs.insert(output.crtcId);
  return crtcs;
}

bool hasConnectedOutput(int fd)
{
  for (const Output &output : outputs(fd))
    if (output.connected)
      return true;
  return false;
}

// The first card driving a connected output, which is also what Qt picks when given this path.
int openDisplayDevice(QString &path)
{
  const QStringList cards = QDir("/dev/dri").entryList({"card*"}, QDir::System, QDir::Name);
  for (const QString &card : cards)
  {
    const QString candidate = "/dev/dri/" + card;
    int fd = open(qPrintable(candidate), O_RDWR | O_CLOEXEC);
    if (fd < 0)
      continue;
    if (hasConnectedOutput(fd))
    {
      path = candidate;
      return fd;
    }
    close(fd);
  }
  return -1;
}

uint64_t planeType(int fd, uint32_t planeId)
{
  uint64_t type = UINT64_MAX;
  drmModeObjectProperties *properties = drmModeObjectGetProperties(fd, planeId, DRM_MODE_OBJECT_PLANE);
  if (!properties)
    return type;

  for (uint32_t i = 0; i < properties->count_props; ++i)
  {
    drmModePropertyRes *property = drmModeGetProperty(fd, properties->props[i]);
    if (property && !strcmp(property->name, "type"))
      type = properties->prop_values[i];
    drmModeFreeProperty(property);
  }
  drmModeFreeObjectProperties(properties);
  return type;
}

bool isArgbOverlay(int fd, const drmModePlane *plane)
{
  if (planeType(fd, plane->plane_id) != DRM_PLANE_TYPE_OVERLAY)
    return false;
  for (uint32_t i = 0; i < plane->count_formats; ++i)
    if (plane->formats[i] == DRM_FORMAT_ARGB8888)
      return true;
  return false;
}

// One "crtc_id,plane_id" pair per CRTC, its first free ARGB8888 overlay plane, in QT_QPA_EGLFS_KMS_PLANES_FOR_CRTCS format.
// CRTCs driving a connected output go first, so overlays shared between CRTCs are not used up by idle ones.
QString uiPlanesForCrtcs(int fd, const QSet<uint32_t> &firstCrtcs, QSet<uint32_t> &servedCrtcs)
{
  QStringList pairs;
  drmModeRes *resources = drmModeGetResources(fd);
  drmModePlaneRes *planes = drmModeGetPlaneResources(fd);
  QSet<uint32_t> taken;

  QList<int> crtcOrder;
  for (int crtc = 0; resources && crtc < resources->count_crtcs; ++crtc)
    if (firstCrtcs.contains(resources->crtcs[crtc]))
      crtcOrder.prepend(crtc);
    else
      crtcOrder.append(crtc);

  for (int crtc : crtcOrder)
  {
    if (!planes)
      break;
    for (uint32_t i = 0; i < planes->count_planes; ++i)
    {
      drmModePlane *plane = drmModeGetPlane(fd, planes->planes[i]);
      const bool usable = plane && (plane->possible_crtcs & (1u << crtc)) && !taken.contains(plane->plane_id) && isArgbOverlay(fd, plane);
      if (usable)
      {
        taken.insert(plane->plane_id);
        servedCrtcs.insert(resources->crtcs[crtc]);
        pairs << QString("%1,%2").arg(resources->crtcs[crtc]).arg(plane->plane_id);
      }
      drmModeFreePlane(plane);
      if (usable)
        break;
    }
  }
  drmModeFreePlaneResources(planes);
  drmModeFreeResources(resources);
  return pairs.join(':');
}

// The UI plane needs an alpha channel for the video below to show through, and Qt only takes the format from its config file.
// Every connector gets an entry, so an output plugged in after startup is transparent too.
QString writeQtConfig(const QString &device, const QList<Output> &outputs)
{
  const QString runtimeDir = qEnvironmentVariable("XDG_RUNTIME_DIR");
  if (runtimeDir.isEmpty())
    return {};

  QJsonArray outputConfigs;
  for (const Output &output : outputs)
    outputConfigs.append(QJsonObject{{"name", output.name}, {"format", "argb8888"}});

  const QJsonObject config{{"device", device}, {"outputs", outputConfigs}};
  QFile file(QDir(runtimeDir).filePath("jellyfin-desktop-eglfs.json"));
  if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate))
    return {};
  file.write(QJsonDocument(config).toJson());
  return file.fileName();
}

bool userConfiguredKms()
{
  for (const char *name : {"QT_QPA_EGLFS_INTEGRATION", "QT_QPA_EGLFS_KMS_ATOMIC", "QT_QPA_EGLFS_KMS_PLANES_FOR_CRTCS", "QT_QPA_EGLFS_KMS_ZPOS", "QT_QPA_EGLFS_KMS_CONFIG"})
    if (qEnvironmentVariableIsSet(name))
      return true;
  return false;
}
}

void EglfsVideoPlane::configure()
{
  const QByteArray platform = qgetenv("QT_QPA_PLATFORM");
  // A hand-tuned eglfs KMS setup is left alone, since any of these variables can contradict the plane layout.
  if ((platform != "eglfs" && !platform.startsWith("eglfs:")) || userConfiguredKms())
    return;

  QString device;
  int fd = openDisplayDevice(device);
  if (fd < 0)
    return;

  const bool atomic = drmSetClientCap(fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1) == 0 && drmSetClientCap(fd, DRM_CLIENT_CAP_ATOMIC, 1) == 0;
  const QList<Output> allOutputs = outputs(fd);
  const QSet<uint32_t> activeCrtcs = connectedCrtcs(allOutputs);
  QSet<uint32_t> servedCrtcs;
  const QString uiPlanes = atomic ? uiPlanesForCrtcs(fd, activeCrtcs, servedCrtcs) : QString();
  close(fd);
  // A connected output left without an overlay would get the UI on the primary plane, where the video goes.
  if (uiPlanes.isEmpty() || !servedCrtcs.contains(activeCrtcs))
    return;

  const QString config = writeQtConfig(device, allOutputs);
  if (config.isEmpty())
    return;

  qputenv("QT_QPA_EGLFS_INTEGRATION", "eglfs_kms");
  qputenv("QT_QPA_EGLFS_KMS_ATOMIC", "1");
  qputenv("QT_QPA_EGLFS_KMS_PLANES_FOR_CRTCS", uiPlanes.toUtf8());
  qputenv("QT_QPA_EGLFS_KMS_ZPOS", "1");
  qputenv("QT_QPA_EGLFS_KMS_CONFIG", config.toUtf8());
  s_enabled = true;
  qInfo() << "eglfs: video on the primary plane, UI on overlay planes" << uiPlanes << "of" << device;
}

bool EglfsVideoPlane::enabled()
{
  return s_enabled;
}

#else

void EglfsVideoPlane::configure()
{
}

bool EglfsVideoPlane::enabled()
{
  return false;
}

#endif
