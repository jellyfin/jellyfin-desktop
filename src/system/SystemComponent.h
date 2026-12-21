#ifndef __SYSTEM_COMPONENT_H__
#define __SYSTEM_COMPONENT_H__

#include "ComponentManager.h"
#include <QTimer>
#include <QElapsedTimer>
#include <QNetworkReply>
#include <QNetworkAccessManager>
#include <QNetworkCookie>
#include <QWebEngineCookieStore>
#include <QJSValue>
#include "utils/Utils.h"
#include "Paths.h"
#include "Names.h"

// System modifiers
#define SYSTEM_MODIFIER_OPENELEC "OpenELEC"

// Network timeouts (milliseconds)
constexpr int NETWORK_REQUEST_TIMEOUT_MS = 30000;
constexpr int CONNECTIVITY_RETRY_INTERVAL_MS = 5000;
constexpr int CONNECTIVITY_TIMEOUT_MS = 60000;

class SystemComponent : public ComponentBase
{
  Q_OBJECT
  DEFINE_SINGLETON(SystemComponent);

public:
  Q_PROPERTY(bool isMacos READ platformIsMac CONSTANT)
  Q_PROPERTY(bool isWindows READ platformIsWindows CONSTANT)
  Q_PROPERTY(bool isLinux READ platformIsLinux CONSTANT)
  Q_PROPERTY(bool isFreeBSD READ platformIsFreeBSD CONSTANT)
  Q_PROPERTY(qreal scale MEMBER m_scale CONSTANT)

  bool componentExport() override { return true; }
  const char* componentName() override { return "system"; }
  bool componentInitialize() override;
  void componentPostInitialize() override;

  Q_INVOKABLE QVariantMap systemInformation() const;
  Q_INVOKABLE void exit();
  Q_INVOKABLE static void restart();

  Q_INVOKABLE void jsLog(int level, QString text);

  Q_INVOKABLE void checkServerConnectivity(QString url);
  Q_INVOKABLE void cancelServerConnectivity();
  // Before the web client is loaded from another server
  Q_INVOKABLE void resetConnections();
  Q_SIGNAL void connectionsReset();
  // id: the one /System/Info/Public reported
  Q_SIGNAL void serverConnectivityResult(QString url, bool success, QString result, QString id);
  // A page's server list; webview.qml decides what to keep
  Q_INVOKABLE void reportServers(const QString& servers) { emit serversReported(servers); }
  Q_SIGNAL void serversReported(const QString& servers);

  static QString extractBaseUrl(const QString& url);
  void resolveUrl(const QString& url, std::function<void(const QString&, const QString&)> callback);
  void handleConnectivityFailure(const QString& url, const QString& error);

  Q_INVOKABLE QString getUserAgent();

  Q_INVOKABLE QString debugInformation();

  Q_INVOKABLE QStringList networkAddresses() const;

  Q_INVOKABLE void openExternalUrl(const QString& url);

  Q_INVOKABLE void runUserScript(QString script);

  Q_INVOKABLE QString getNativeShellScript();

  Q_INVOKABLE void fetchPageForCSPWorkaround(QString url);
  Q_SIGNAL void pageContentReady(QString html, QString finalUrl, bool hadCSP);

  Q_INVOKABLE void checkForUpdates();

  // called by the web-client when everything is properly inited
  Q_INVOKABLE void hello(const QString& version);

  Q_INVOKABLE QString getCapabilitiesString();
  Q_SIGNAL void capabilitiesChanged(const QString& capabilities);
  Q_SIGNAL void userInfoChanged();

  Q_SIGNAL void updateInfoEmitted(QString url);

  // possible os types type enum
  enum PlatformType
  {
    platformTypeUnknown,
    platformTypeOsx,
    platformTypeWindows,
    platformTypeLinux,
    platformTypeOpenELEC,
    platformTypeFreeBSD
  };

  // possible values for target types
  enum PlatformArch
  {
    platformArchUnknown,
    platformArchX86_32,
    platformArchX86_64,
    platformArchRpi2
  };

  inline PlatformType getPlatformType() { return m_platformType; }
  inline PlatformArch getPlatformArch() { return m_platformArch; }

  QString getPlatformTypeString() const;
  QString getPlatformArchString() const;

  inline bool isOpenELEC() const { return m_platformType == platformTypeOpenELEC; }
  bool isWebClientConnected() const { return !m_webClientVersion.isEmpty(); }

  inline QString authenticationToken() { return m_authenticationToken; }

  Q_INVOKABLE void crashApp();

  void updateScale(qreal scale);

  QSslConfiguration getSSLConfiguration();

protected:
  // For OriginStorage.qml only: the web channel skips methods that are not public
  Q_INVOKABLE void watchCookies(QObject* profile);
  Q_INVOKABLE void deleteCookies(const QString& host);

private Q_SLOTS:
  void updateInfoHandler(QNetworkReply* reply);

signals:
  void hostMessage(const QString& message);
  void settingsMessage(const QString& setting, const QString& value);
  void scaleChanged(qreal scale);

private:
  explicit SystemComponent(QObject* parent = nullptr);
  static QMap<QString, QString> networkInterfaces();

  bool platformIsWindows() const { return m_platformType == platformTypeWindows; }
  bool platformIsMac() const { return m_platformType == platformTypeOsx; }
  bool platformIsLinux() const { return m_platformType == platformTypeLinux; }
  bool platformIsFreeBSD() const { return m_platformType == platformTypeFreeBSD; }

  void setReplyTimeout(QNetworkReply* reply, int ms);

  QNetworkAccessManager* m_networkManager;
  QWebEngineCookieStore* m_cookieStore = nullptr;
  QList<QNetworkCookie> m_cookies;
  PlatformType m_platformType;
  PlatformArch m_platformArch;
  bool m_doLogMessages;
  QString m_authenticationToken;
  QString m_webClientVersion;
  qreal m_scale;
  QNetworkReply* m_connectivityCheckReply;
  QNetworkReply* m_resolveUrlReply;
  QTimer* m_connectivityRetryTimer;
  QString m_pendingConnectivityUrl;
  QElapsedTimer m_connectivityDeadline;

};

#endif
