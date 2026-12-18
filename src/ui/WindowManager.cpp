#include "WindowManager.h"
#include "core/Globals.h"
#include "settings/SettingsComponent.h"
#include "settings/SettingsSection.h"
#include "player/PlayerComponent.h"
#include "display/DisplayComponent.h"
#include "taskbar/TaskbarComponent.h"
#include "input/InputComponent.h"
#include "utils/Utils.h"
#include "system/SystemComponent.h"

#include <QCursor>
#include <QEvent>
#include <QGuiApplication>
#include <QScreen>
#include <QDebug>
#include <QQmlProperty>

#include <QOpenGLContext>
#include <QOpenGLFunctions>

#ifdef Q_OS_WIN
#include <QtGui/qpa/qplatformwindow_p.h>
#endif


///////////////////////////////////////////////////////////////////////////////////////////////////
WindowManager& WindowManager::Get()
{
  static WindowManager instance;
  return instance;
}

///////////////////////////////////////////////////////////////////////////////////////////////////
WindowManager::WindowManager(QObject* parent)
  : ComponentBase(parent),
    m_window(nullptr),
    m_webView(nullptr),
    m_enforcingZoom(false),
    m_ignoreFullscreenSettingsChange(0),
    m_cursorVisible(true),
    m_cursorInsideWindow(true),
    m_cursorHideTimer(nullptr),
    m_previousVisibility(QWindow::Windowed),
    m_geometrySaveTimer(nullptr),
    m_initialSize(),
    m_initialScreenSize()
{
  m_cursorHideTimer = new QTimer(this);
  m_cursorHideTimer->setSingleShot(true);
  m_cursorHideTimer->setInterval(3000);
  connect(m_cursorHideTimer, &QTimer::timeout, this, &WindowManager::onCursorHideTimeout);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
WindowManager::~WindowManager()
{
  if (!m_cursorVisible)
    setCursorVisibility(true);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::componentPostInitialize()
{
  // Window not available yet - will be initialized via initializeWindow()
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::initializeWindow(QQuickWindow* window)
{
  m_window = window;

  if (!m_window)
  {
    qCritical() << "WindowManager: Failed to get main window";
    return;
  }

#ifdef Q_OS_MAC
  OSXUtils::SetupWindowMenu();
#endif

#ifdef Q_OS_WIN
  // Windows 11 with Advanced Color (HDR or Auto Color Management): a
  // borderless OpenGL window that exactly matches the monitor rectangle can
  // make DWM and the Intel GL driver reconfigure the display in a loop,
  // flashing the screen every 1-2 seconds. Qt's documented workaround keeps
  // a 1px border in fullscreen so the window no longer matches the monitor
  // rect exactly. See issue #1370.
  if (auto *nativeWindow = window->nativeInterface<QNativeInterface::Private::QWindowsWindow>())
    nativeWindow->setHasBorderInFullScreen(true);
#endif

  // Initialize components that need window reference
  PlayerComponent::Get().setWindow(m_window);
  DisplayComponent::Get().setApplicationWindow(m_window);
  TaskbarComponent::Get().setWindow(m_window);

  // Install event filter to track cursor enter/leave and mouse activity
  m_window->installEventFilter(this);
  qApp->installEventFilter(this);

  // Connect to video playback and fullscreen state changes for cursor auto-hide
  connect(&PlayerComponent::Get(), &PlayerComponent::videoPlayingChanged,
          this, &WindowManager::updateCursorIdleState);
  connect(this, &WindowManager::fullScreenSwitched,
          this, &WindowManager::updateCursorIdleState);

  // Register host command for fullscreen toggle
  InputComponent::Get().registerHostCommand("fullscreen", this, "toggleFullscreen");

  // Load and apply saved geometry
  loadGeometry();

  // Connect to settings
  connectSettings();

  // Apply initial settings
  applySettings();

  // Setup screen management
  updateScreens();

  // Debounced disk sync timer (30s)
  // Values are written to memory immediately, timer syncs to disk
  m_geometrySaveTimer = new QTimer(this);
  m_geometrySaveTimer->setSingleShot(true);
  m_geometrySaveTimer->setInterval(30000);
  connect(m_geometrySaveTimer, &QTimer::timeout, this, []() {
    // STATE section is storage, so use saveStorage()
    SettingsComponent::Get().saveStorage();
  });

  // Connect to window visibility changes (for fullscreen tracking)
  connect(m_window, &QQuickWindow::visibilityChanged,
          this, &WindowManager::onVisibilityChanged);

  // Separate handlers for size and position
  // Use deferred save to ensure windowState is updated before checking
  // (geometry signals fire before state signals during maximize transition)
  auto scheduleSizeSave = [this]() {
    QTimer::singleShot(0, this, [this]() {
      if (m_window) {
        saveWindowSize();
        m_geometrySaveTimer->start();  // Debounced disk sync
      }
    });
  };

  auto schedulePositionSave = [this]() {
    QTimer::singleShot(0, this, [this]() {
      if (m_window) {
        saveWindowPosition();
        m_geometrySaveTimer->start();  // Debounced disk sync
      }
    });
  };

  // Connect to window state changes (for maximize tracking)
  connect(m_window, &QWindow::windowStateChanged, this, scheduleSizeSave);

  // Size tracking
  connect(m_window, &QQuickWindow::widthChanged, this, scheduleSizeSave);
  connect(m_window, &QQuickWindow::heightChanged, this, scheduleSizeSave);

  // Position tracking only on non-Wayland (Wayland compositor controls positioning)
  if (!isWayland())
  {
    connect(m_window, &QQuickWindow::xChanged, this, schedulePositionSave);
    connect(m_window, &QQuickWindow::yChanged, this, schedulePositionSave);
  }

  // Connect to application shutdown
  connect(qApp, &QGuiApplication::aboutToQuit,
          this, &WindowManager::saveGeometrySlot);

  // Find web view and connect to zoom changes
  m_webView = m_window->findChild<QQuickItem*>("web");
  if (m_webView)
  {
    connect(m_webView, SIGNAL(zoomFactorChanged()), this, SLOT(onZoomFactorChanged()));
    enforceZoom();
  }

  m_infoTimer = new QTimer(this);
  m_infoTimer->setInterval(1000);

  m_systemDebugInfo = SystemComponent::Get().debugInformation();

  connect(m_infoTimer, &QTimer::timeout, this, &WindowManager::updateDebugInfo);
  connect(m_window, &QQuickWindow::beforeSynchronizing, this, &WindowManager::updateOpenGLInfo, static_cast<Qt::ConnectionType>(Qt::DirectConnection|Qt::SingleShotConnection));

  QQmlProperty(m_window, "showDebugLayer").connectNotifySignal(this, SLOT(onShowDebugLayerChanged()));
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::setAlwaysOnTop(bool enable)
{
  if (!m_window)
    return;

  Qt::WindowFlags flags = m_window->flags();
  Qt::WindowFlags onTopFlags = Qt::WindowStaysOnTopHint;

#if defined(Q_OS_LINUX) || defined(Q_OS_FREEBSD)
  // X11 needs bypass hint, Wayland doesn't support it
  if (QGuiApplication::platformName() == "xcb")
    onTopFlags |= Qt::X11BypassWindowManagerHint;
#endif

  if (enable)
    m_window->setFlags(flags | onTopFlags);
  else
    m_window->setFlags(flags & ~onTopFlags);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
bool WindowManager::isAlwaysOnTop() const
{
  if (!m_window)
    return false;

  Qt::WindowFlags checkFlags = Qt::WindowStaysOnTopHint;

#if defined(Q_OS_LINUX) || defined(Q_OS_FREEBSD)
  if (QGuiApplication::platformName() == "xcb")
    checkFlags |= Qt::X11BypassWindowManagerHint;
#endif

  return (m_window->flags() & checkFlags) == checkFlags;
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::toggleAlwaysOnTop()
{
  setAlwaysOnTop(!isAlwaysOnTop());
}

///////////////////////////////////////////////////////////////////////////////////////////////////
bool WindowManager::isWayland() const
{
  return QGuiApplication::platformName() == "wayland";
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::setFullScreen(bool enable)
{
  if (!m_window)
    return;

  if (enable)
  {
    // Use showFullScreen()
    m_window->showFullScreen();
    updateForcedScreen();
  }
  else
  {
    // Exit fullscreen: restore to previous state
    qDebug() << "setFullScreen(false): m_previousVisibility=" << m_previousVisibility
             << "(Maximized=" << QWindow::Maximized << ")";
    if (m_previousVisibility == QWindow::Maximized)
    {
      // show() + showMaximized()
      qDebug() << "setFullScreen(false): show + showMaximized";
      m_window->show();
      m_window->showMaximized();
    }
    else
    {
      qDebug() << "setFullScreen(false): restoring to windowed";
      m_window->showNormal();
    }
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
bool WindowManager::isFullScreen() const
{
  if (!m_window)
    return false;

  return m_window->visibility() == QWindow::FullScreen;
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::toggleFullscreen()
{
  setFullScreen(!isFullScreen());
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::setCursorVisibility(bool visible)
{
  if (visible == m_cursorVisible)
    return;

  m_cursorVisible = visible;

  if (visible)
    qApp->restoreOverrideCursor();
  else
    qApp->setOverrideCursor(QCursor(Qt::BlankCursor));

#ifdef Q_OS_MAC
  if (m_cursorInsideWindow || visible)
    OSXUtils::SetCursorVisible(visible);
#endif
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::resetCursorIdleTimer()
{
  handleCursorActivity();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::handleCursorActivity()
{
  if (!m_cursorVisible)
    setCursorVisibility(true);

  if (isFullScreen() && PlayerComponent::Get().isVideoPlaying() && m_cursorInsideWindow)
  {
    m_cursorHideTimer->start(3000);
  }
  else
  {
    m_cursorHideTimer->stop();
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::onCursorHideTimeout()
{
  if (isFullScreen() && PlayerComponent::Get().isVideoPlaying() && m_cursorInsideWindow)
  {
    setCursorVisibility(false);
  }
  else
  {
    setCursorVisibility(true);
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::updateCursorIdleState()
{
  if (isFullScreen() && PlayerComponent::Get().isVideoPlaying() && m_cursorInsideWindow)
  {
    if (!m_cursorHideTimer->isActive() && m_cursorVisible)
      m_cursorHideTimer->start(3000);
  }
  else
  {
    m_cursorHideTimer->stop();
    setCursorVisibility(true);
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
bool WindowManager::eventFilter(QObject* watched, QEvent* event)
{
  switch (event->type())
  {
    case QEvent::MouseMove:
    case QEvent::MouseButtonPress:
    case QEvent::MouseButtonRelease:
    case QEvent::MouseButtonDblClick:
    case QEvent::Wheel:
      handleCursorActivity();
      break;
    default:
      break;
  }

  if (watched == m_window)
  {
    if (event->type() == QEvent::Enter)
    {
      m_cursorInsideWindow = true;
      handleCursorActivity();
    }
    else if (event->type() == QEvent::Leave)
    {
      m_cursorInsideWindow = false;
      m_cursorHideTimer->stop();
      setCursorVisibility(true);
    }
  }
  return ComponentBase::eventFilter(watched, event);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::raiseWindow()
{
  if (!m_window)
    return;

  // Restore from minimized state if needed
  if (m_window->windowState() & Qt::WindowMinimized)
    m_window->setWindowState(static_cast<Qt::WindowState>(m_window->windowState() & ~Qt::WindowMinimized));

  // Raise and request activation
  // Note: Wayland blocks requestActivate() for security (prevents focus stealing)
  // On Wayland, window will be raised but user must click to activate
  // show() on a visible window means showNormal() on desktop Linux and would leave fullscreen
  if (!m_window->isVisible())
    m_window->show();
  m_window->raise();
  m_window->requestActivate();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::onVisibilityChanged(QWindow::Visibility visibility)
{
  qDebug() << "onVisibilityChanged: visibility=" << visibility
           << "m_previousVisibility=" << m_previousVisibility;

  bool isFS = (visibility == QWindow::FullScreen);
  bool wasFS = (m_previousVisibility == QWindow::FullScreen);

  // Kiosk mode: force back to fullscreen if user tried to exit
  if (!isFS)
  {
    bool forceAlwaysFS = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "forceAlwaysFS").toBool();
    if (forceAlwaysFS)
    {
      setFullScreen(true);
      return;
    }
  }

  // Track previous visibility (only when NOT fullscreen or hidden)
  // Preserve pre-fullscreen state for restore
  if (visibility != QWindow::FullScreen && visibility != QWindow::Hidden)
  {
    qDebug() << "onVisibilityChanged: updating m_previousVisibility from" << m_previousVisibility << "to" << visibility;
    m_previousVisibility = visibility;
  }
  else
  {
    qDebug() << "onVisibilityChanged: NOT updating m_previousVisibility (visibility is FS or Hidden)";
  }

  // Update fullscreen setting (in-memory only) when state changes
  if (isFS != wasFS)
  {
    SettingsSection* section = SettingsComponent::Get().getSection(SETTINGS_SECTION_MAIN);
    if (section)
      section->setValueNoSave("fullscreen", isFS);

    emit fullScreenSwitched();
  }

  updateWindowState(false);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::onScreenAdded(QScreen* screen)
{
  if (!screen)
    return;

  qDebug() << "Screen added:" << screen->name();

  // Connect to new screen's signals
  connect(screen, &QScreen::geometryChanged,
          this, &WindowManager::onScreenGeometryChanged);
  connect(screen, &QScreen::logicalDotsPerInchChanged,
          this, &WindowManager::onScreenDpiChanged);

  updateScreens();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::onScreenRemoved(QScreen* screen)
{
  qDebug() << "Screen removed:" << (screen ? screen->name() : "unknown");

  updateScreens();

  // Check if window was on removed screen
  if (m_window && screen && m_currentScreenName == screen->name())
  {
    qDebug() << "Window was on removed screen, moving to primary";
    QScreen* primary = QGuiApplication::primaryScreen();
    if (primary)
      m_window->setScreen(primary);
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::onScreenGeometryChanged(const QRect& geometry)
{
  Q_UNUSED(geometry);
  qDebug() << "Screen geometry changed";
  updateScreens();
  updateWindowState();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::onScreenDpiChanged(qreal dpi)
{
  Q_UNUSED(dpi);
  qDebug() << "Screen DPI changed";
  updateScreens();
  updateWindowState();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::updateMainSectionSettings(const QVariantMap& values)
{
  // Fullscreen
  if (values.contains("fullscreen"))
  {
    bool fs = values["fullscreen"].toBool();
    if (fs != isFullScreen())
      setFullScreen(fs);
  }

  // Always on top
  if (values.contains("alwaysOnTop"))
  {
    bool onTop = values["alwaysOnTop"].toBool();
    if (onTop != isAlwaysOnTop())
      setAlwaysOnTop(onTop);
  }

  // Web mode
  if (values.contains("webMode"))
  {
    QString mode = values["webMode"].toString();
    bool desktopMode = (mode == "desktop");
    m_window->setProperty("webDesktopMode", desktopMode);
  }

  // Forced screen
  if (values.contains("forceFSScreen"))
  {
    if (isFullScreen())
      updateForcedScreen();
  }

  // Always fullscreen
  if (values.contains("forceAlwaysFS"))
  {
    bool alwaysFS = values["forceAlwaysFS"].toBool();
    if (alwaysFS && !isFullScreen())
      setFullScreen(true);
  }

  // Startup URL
  if (values.contains("startupurl"))
  {
    QString url = values["startupurl"].toString();
    if (!url.isEmpty())
      m_window->setProperty("webUrl", url);
  }

  // Browser zoom
  if (values.contains("allowBrowserZoom"))
    enforceZoom();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::updateWindowState(bool saveGeo)
{
  updateCurrentScreen();

  if (saveGeo)
    saveGeometry();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::saveGeometrySlot()
{
  qDebug() << "saveGeometrySlot: called (app shutdown)";

  // Called on app shutdown - stop pending timer and sync immediately
  if (m_geometrySaveTimer && m_geometrySaveTimer->isActive())
  {
    qDebug() << "saveGeometrySlot: stopping pending timer";
    m_geometrySaveTimer->stop();
  }

  saveGeometry();

  qDebug() << "saveGeometrySlot: calling saveStorage()";
  // STATE section is storage, so use saveStorage()
  SettingsComponent::Get().saveStorage();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::loadGeometry()
{
  qDebug() << "loadGeometry: loading...";
  qDebug() << "loadGeometry: sizeWidthKey=" << sizeWidthKey()
           << "sizeHeightKey=" << sizeHeightKey()
           << "maximizedKey=" << maximizedKey();

  QRect rect = loadGeometryRect();
  qDebug() << "loadGeometry: loadGeometryRect returned" << rect;

  // Remember whether we are restoring a size the user saved, or falling back to the
  // default. saveWindowSize() only drops the saved keys when the window is still at
  // the untouched default size, so a restored size must never count as "unchanged".
  const bool restoredSavedSize = rect.isValid() && fitsInScreens(rect);

  // Validate geometry fits in available screens
  if (!fitsInScreens(rect))
  {
    QScreen* primary = QGuiApplication::primaryScreen();
    if (primary)
    {
      QRect screenRect = primary->geometry();
      rect = QRect(
        screenRect.x() + (screenRect.width() - WEBUI_SIZE.width()) / 2,
        screenRect.y() + (screenRect.height() - WEBUI_SIZE.height()) / 2,
        WEBUI_SIZE.width(),
        WEBUI_SIZE.height()
      );
    }
    else
    {
      rect = QRect(0, 0, WEBUI_SIZE.width(), WEBUI_SIZE.height());
    }
  }

  // Apply minimum size
  if (rect.width() < WINDOWW_MIN_SIZE.width())
    rect.setWidth(WINDOWW_MIN_SIZE.width());
  if (rect.height() < WINDOWW_MIN_SIZE.height())
    rect.setHeight(WINDOWW_MIN_SIZE.height());

  // On Wayland, center window (position not restored)
  if (isWayland())
  {
    QScreen* primary = QGuiApplication::primaryScreen();
    if (primary)
    {
      QRect screenRect = primary->geometry();
      rect.moveTo(
        screenRect.x() + (screenRect.width() - rect.width()) / 2,
        screenRect.y() + (screenRect.height() - rect.height()) / 2
      );
    }
  }

  // Restore size first
  m_window->resize(rect.size());
  m_windowedGeometry = rect;

  // Store the default size so saveWindowSize() can tell whether the user ever changed
  // it. When a saved size was restored there is no "untouched default" to compare
  // against, so leave it invalid; the saved size then always stays saved.
  m_initialSize = restoredSavedSize ? QSize() : rect.size();
  QScreen* primary = QGuiApplication::primaryScreen();
  if (primary)
    m_initialScreenSize = primary->geometry().size();

  // Restore to last screen (before position/maximize)
  QScreen* lastScreen = loadLastScreen();
  if (lastScreen)
    m_window->setScreen(lastScreen);

  // Restore position (only on non-Wayland)
  if (!isWayland())
    m_window->setPosition(rect.topLeft());

  // Restore maximized state after size
  bool wasMaximized = SettingsComponent::Get().value(SETTINGS_SECTION_STATE, maximizedKey()).toBool();
  // Fallback to legacy key
  if (!wasMaximized)
    wasMaximized = SettingsComponent::Get().value(SETTINGS_SECTION_STATE, "maximized").toBool();

  if (wasMaximized)
  {
    m_previousVisibility = QWindow::Maximized;
    m_window->setWindowState(Qt::WindowMaximized);
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
// Config key helpers (per-screen-configuration)
QString WindowManager::configKeyPrefix() const
{
  auto screenCount = QGuiApplication::screens().size();
  if (screenCount == 1)
  {
    QScreen* primary = QGuiApplication::primaryScreen();
    if (primary)
    {
      QRect geo = primary->geometry();
      return QString("%1x%2 screen: ").arg(geo.width()).arg(geo.height());
    }
  }
  return QString("%1 screens: ").arg(screenCount);
}

QString WindowManager::sizeWidthKey() const { return configKeyPrefix() + "Width"; }
QString WindowManager::sizeHeightKey() const { return configKeyPrefix() + "Height"; }
QString WindowManager::maximizedKey() const { return configKeyPrefix() + "Window-Maximized"; }
QString WindowManager::positionXKey() const { return configKeyPrefix() + "XPosition"; }
QString WindowManager::positionYKey() const { return configKeyPrefix() + "YPosition"; }
QString WindowManager::screenNameKey() const { return "ScreenName"; }

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::saveWindowSize()
{
  if (!m_window)
    return;

  SettingsSection* section = SettingsComponent::Get().getSection(SETTINGS_SECTION_STATE);
  if (!section)
    return;

  bool isMaximized = m_window->windowState() & Qt::WindowMaximized;
  bool isFullScreen = m_window->windowState() & Qt::WindowFullScreen;

  qDebug() << "saveWindowSize: windowState=" << m_window->windowState()
           << "isMaximized=" << isMaximized << "isFullScreen=" << isFullScreen
           << "currentSize=" << m_window->size()
           << "m_windowedGeometry=" << m_windowedGeometry;

  // Only save size if NOT maximized or fullscreen
  if (!isMaximized && !isFullScreen)
  {
    QSize size = m_window->size();
    m_windowedGeometry.setSize(size);

    // Revert to default only if the window still has the untouched default size it was
    // created with (m_initialSize is invalid when a saved size was restored instead).
    QScreen* primary = QGuiApplication::primaryScreen();
    QSize currentScreenSize = primary ? primary->geometry().size() : QSize();
    bool sizeUnchanged = (m_initialSize.isValid() && size == m_initialSize && currentScreenSize == m_initialScreenSize);

    qDebug() << "saveWindowSize: NOT maximized, saving size=" << size
             << "sizeUnchanged=" << sizeUnchanged
             << "m_initialSize=" << m_initialSize;

    if (sizeUnchanged)
    {
      // Revert to default (remove keys)
      qDebug() << "saveWindowSize: reverting to default (size unchanged)";
      section->resetValue(sizeWidthKey());
      section->resetValue(sizeHeightKey());
    }
    else
    {
      // Write to memory (disk sync happens on timer)
      qDebug() << "saveWindowSize: writing" << sizeWidthKey() << "=" << size.width()
               << sizeHeightKey() << "=" << size.height();
      section->setValue(sizeWidthKey(), size.width());
      section->setValue(sizeHeightKey(), size.height());
    }
  }
  else
  {
    qDebug() << "saveWindowSize: IS maximized/fullscreen, NOT saving size, preserving m_windowedGeometry=" << m_windowedGeometry;
  }

  // Revert maximized key when not maximized (if no default exists)
  // Don't change maximized state when in fullscreen (preserve pre-fullscreen state)
  if (!isFullScreen)
  {
    if (!isMaximized)
    {
      qDebug() << "saveWindowSize: resetting maximized key";
      section->resetValue(maximizedKey());
    }
    else
    {
      qDebug() << "saveWindowSize: setting maximized=true, key=" << maximizedKey();
      section->setValue(maximizedKey(), true);
    }
  }
  else
  {
    qDebug() << "saveWindowSize: in fullscreen, not changing maximized key";
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::saveWindowPosition()
{
  if (!m_window)
    return;

  // no-op on Wayland
  if (isWayland())
    return;

  // Skip if maximized
  if (m_window->windowState() & Qt::WindowMaximized)
    return;

  SettingsSection* section = SettingsComponent::Get().getSection(SETTINGS_SECTION_STATE);
  if (!section)
    return;

  m_windowedGeometry.moveTo(m_window->position());

  // Write to memory (disk sync happens on timer)
  section->setValue(positionXKey(), m_window->x());
  section->setValue(positionYKey(), m_window->y());
  section->setValue(screenNameKey(), m_currentScreenName);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::saveGeometry()
{
  saveWindowSize();
  saveWindowPosition();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
QRect WindowManager::loadGeometryRect()
{
  // Read per-screen-configuration keys
  int width = SettingsComponent::Get().value(SETTINGS_SECTION_STATE, sizeWidthKey()).toInt();
  int height = SettingsComponent::Get().value(SETTINGS_SECTION_STATE, sizeHeightKey()).toInt();

  qDebug() << "loadGeometryRect: read width=" << width << "height=" << height
           << "from keys" << sizeWidthKey() << sizeHeightKey();

  // Fallback to legacy geometry string if new keys don't exist
  if (width <= 0 || height <= 0)
  {
    QString geoStr = SettingsComponent::Get().value(SETTINGS_SECTION_STATE, "geometry").toString();
    qDebug() << "loadGeometryRect: falling back to legacy geometry=" << geoStr;
    if (!geoStr.isEmpty())
    {
      QStringList parts = geoStr.split(',');
      if (parts.size() == 4)
      {
        return QRect(parts[0].toInt(), parts[1].toInt(), parts[2].toInt(), parts[3].toInt());
      }
    }
    // No saved geometry - return invalid rect to trigger centering
    qDebug() << "loadGeometryRect: no saved geometry, returning invalid rect";
    return QRect();
  }

  int x = 0, y = 0;
  if (!isWayland())
  {
    x = SettingsComponent::Get().value(SETTINGS_SECTION_STATE, positionXKey()).toInt();
    y = SettingsComponent::Get().value(SETTINGS_SECTION_STATE, positionYKey()).toInt();
  }

  qDebug() << "loadGeometryRect: returning" << QRect(x, y, width, height);
  return QRect(x, y, width, height);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
bool WindowManager::fitsInScreens(const QRect& rc)
{
  for (QScreen* screen : QGuiApplication::screens())
  {
    if (screen->geometry().intersects(rc))
      return true;
  }
  return false;
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::updateScreens()
{
  // Connect to all screen signals
  for (QScreen* screen : QGuiApplication::screens())
  {
    connect(screen, &QScreen::geometryChanged,
            this, &WindowManager::onScreenGeometryChanged, Qt::UniqueConnection);
    connect(screen, &QScreen::logicalDotsPerInchChanged,
            this, &WindowManager::onScreenDpiChanged, Qt::UniqueConnection);
  }

  // Connect to app screen add/remove
  connect(qApp, &QGuiApplication::screenAdded,
          this, &WindowManager::onScreenAdded, Qt::UniqueConnection);
  connect(qApp, &QGuiApplication::screenRemoved,
          this, &WindowManager::onScreenRemoved, Qt::UniqueConnection);

  updateCurrentScreen();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::updateCurrentScreen()
{
  QScreen* screen = findCurrentScreen();
  if (screen)
  {
    QString newName = screen->name();
    if (newName != m_currentScreenName)
    {
      qDebug() << "Current screen changed:" << m_currentScreenName << "->" << newName;
      m_currentScreenName = newName;
    }
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
QScreen* WindowManager::findCurrentScreen()
{
  if (!m_window)
    return QGuiApplication::primaryScreen();

  QRect windowRect = m_window->geometry();
  QScreen* bestScreen = nullptr;
  int maxIntersect = 0;

  for (QScreen* screen : QGuiApplication::screens())
  {
    QRect intersect = screen->geometry().intersected(windowRect);
    int area = intersect.width() * intersect.height();
    if (area > maxIntersect)
    {
      maxIntersect = area;
      bestScreen = screen;
    }
  }

  return bestScreen ? bestScreen : QGuiApplication::primaryScreen();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
QScreen* WindowManager::loadLastScreen()
{
  QString screenName = SettingsComponent::Get().value(SETTINGS_SECTION_STATE, "lastusedscreen").toString();

  if (screenName.isEmpty())
    return QGuiApplication::primaryScreen();

  for (QScreen* screen : QGuiApplication::screens())
  {
    if (screen->name() == screenName)
    {
      qDebug() << "Restored to last screen:" << screenName;
      return screen;
    }
  }

  qDebug() << "Last screen not found:" << screenName << "using primary";
  return QGuiApplication::primaryScreen();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::updateForcedScreen()
{
  QString forcedScreen = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "forceFSScreen").toString();

  if (forcedScreen.isEmpty() || !isFullScreen())
    return;

  for (QScreen* screen : QGuiApplication::screens())
  {
    if (screen->name() == forcedScreen)
    {
      qDebug() << "Forcing fullscreen to screen:" << forcedScreen;
      m_window->setScreen(screen);
      m_window->setVisibility(QWindow::FullScreen);
      return;
    }
  }

  qDebug() << "Forced screen not found:" << forcedScreen;
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::connectSettings()
{
  connect(SettingsComponent::Get().getSection(SETTINGS_SECTION_MAIN),
          &SettingsSection::valuesUpdated,
          this, &WindowManager::updateMainSectionSettings);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::applySettings()
{
  // Read and apply all settings
  QVariantMap values;
  values["fullscreen"] = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "fullscreen");
  values["alwaysOnTop"] = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "alwaysOnTop");
  values["webMode"] = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "webMode");
  values["forceFSScreen"] = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "forceFSScreen");
  values["forceAlwaysFS"] = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "forceAlwaysFS");
  values["startupurl"] = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "startupurl");

  updateMainSectionSettings(values);
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::onZoomFactorChanged()
{
  enforceZoom();
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::updateDebugInfo()
{
  QString debugInfo = m_systemDebugInfo;
  debugInfo += DisplayComponent::Get().debugInformation();
  debugInfo += m_openglInfo;

  QString infoString;
  QDebug info(&infoString);
  info << "Qt windowing info:\n";
  info << "  FS: " << m_window->visibility() << "\n";
  info << "  Geo: " << m_window->geometry() << "\n";
  for (QScreen* scr : QGuiApplication::screens())
  {
    info << "  Screen" << scr->name() << scr->geometry() << "\n";
  }
  info << "\n";
  debugInfo += infoString;

  m_window->setProperty("debugInfo", debugInfo);
  m_window->setProperty("videoInfo", PlayerComponent::Get().videoInformation());
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::onShowDebugLayerChanged() {
  if(m_window->property("showDebugLayer").toBool()) {
    m_infoTimer->start();
    updateDebugInfo();
  } else {
    m_infoTimer->stop();
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::updateOpenGLInfo() {
  m_openglInfo = "";
  QOpenGLContext* glctx = QOpenGLContext::currentContext();
  if (glctx && glctx->isValid())
  {
    m_openglInfo += "\nOpenGL:\n";
    GLenum syms[4] = {GL_VENDOR, GL_RENDERER, GL_VERSION, GL_SHADING_LANGUAGE_VERSION};
    for (auto sym : syms)
    {
      auto s = glctx->functions()->glGetString(sym);
      if (s)
        m_openglInfo += QString("  ") + QString::fromUtf8(s) + "\n";
    }
    m_openglInfo += "\n";
  }
}

///////////////////////////////////////////////////////////////////////////////////////////////////
void WindowManager::enforceZoom()
{
  if (!m_webView || m_enforcingZoom)
    return;

  bool allowZoom = SettingsComponent::Get().value(SETTINGS_SECTION_MAIN, "allowBrowserZoom").toBool();
  if (!allowZoom)
  {
    qreal currentZoom = m_webView->property("zoomFactor").toReal();
    if (currentZoom != 1.0)
    {
      m_enforcingZoom = true;
      m_webView->setProperty("zoomFactor", 1.0);
      m_enforcingZoom = false;
    }
  }
}
