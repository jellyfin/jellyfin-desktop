#include <QtTest/QtTest>
#include "player/PlayerComponent.h"
#include "power/PowerComponent.h"

class TestablePowerComponent : public PowerComponent
{
public:
  bool screensaverEnabled = true;

protected:
  void doDisableScreensaver() override { screensaverEnabled = false; }
  void doEnableScreensaver() override { screensaverEnabled = true; }
};

class TestPowerComponent : public QObject
{
  Q_OBJECT

private slots:
  void testScreensaverDuringPlayback()
  {
    TestablePowerComponent power;
    power.componentPostInitialize();
    auto& player = PlayerComponent::Get();

    player.notifyPlaybackState("Playing", false);
    QVERIFY(power.screensaverEnabled);

    player.notifyPlaybackState("Playing", true);
    QVERIFY(!power.screensaverEnabled);

    player.notifyPlaybackState("Paused", false);
    QVERIFY(power.screensaverEnabled);

    player.notifyPlaybackState("Playing", true);
    QVERIFY(!power.screensaverEnabled);

    player.notifyPlaybackState("Playing", false);
    QVERIFY(power.screensaverEnabled);

    player.notifyPlaybackState("Playing", true);
    player.notifyPlaybackStop(false);
    QVERIFY(power.screensaverEnabled);
  }
};

QTEST_GUILESS_MAIN(TestPowerComponent)
#include "test_powercomponent.moc"
