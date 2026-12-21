import QtQuick
import QtWebEngine

// Edits an origin's storage from a hidden blank page under that origin (loadHtml),
// without requesting anything from the server.
Item
{
  id: root

  // Same profile, same storage
  property alias profile: page.profile
  // Only this view has the web channel
  property var webView: null
  // State in webview.qml that pages can't write
  property var store: null

  // knownServers before its last change
  property var known: []
  property string shownUrl: ""
  property var cleaning: []
  // Deleted this run, cleanup not tried yet
  property var deletedNow: []

  property var queue: []
  property var task: null
  property int lastTaskId: 0

  Component.onCompleted:
  {
    known = list("knownServers");
    components.system.watchCookies(profile);
    store.knownServersChanged.connect(forgetDeleted);
    cleanUp();
  }

  function list(key)
  {
    return JSON.parse(store[key] || "[]");
  }

  function isAt(url, origin)
  {
    return (url + "/").indexOf(origin + "/") === 0;
  }

  function pageLoaded(url)
  {
    shownUrl = url;
    cleanUp();
  }

  function forgetDeleted()
  {
    var left = list("knownServers");
    // Added again: keep its new login, the old data may stay
    var pending = list("pendingServerCleanup").filter(function(server) {
      return !left.some(function(entry) { return entry.Id === server.Id; });
    });
    known.forEach(function(server) {
      if (left.some(function(entry) { return entry.Id === server.Id; }))
        return;
      pending.push({ Id: server.Id, Origin: server.Origin });
      // Once, even if deleted again during cleanup
      if (deletedNow.indexOf(server.Id) < 0)
        deletedNow.push(server.Id);

      // Skip if a remaining server shares the origin
      if (left.some(function(entry) { return entry.Origin === server.Origin; }))
        return;
      // At next start (main.cpp): clearHttpCache() resets the profile network under the open page
      store.clearWebCachesAtStart = true;
      // Since Qt 6.8
      if (profile.listPermissionsForOrigin)
        profile.listPermissionsForOrigin(server.Origin).forEach(function(permission) { permission.reset(); });
      // Cookies are per host, not per origin
      var host = new URL(server.Origin).hostname;
      if (!left.some(function(entry) { return new URL(entry.Origin).hostname === host; }))
        components.system.deleteCookies(host);
    });
    known = left;
    // Kept until cleaned, so at worst it is retried next start
    store.pendingServerCleanup = JSON.stringify(pending);
    cleanUp();
  }

  function cleanUp()
  {
    var left = list("knownServers");
    list("pendingServerCleanup").forEach(function(server) {
      // Leave the shown page alone; it is cleaned once the view has left it
      if (isAt(shownUrl, server.Origin) || cleaning.indexOf(server.Id) >= 0)
        return;
      var keepOrigin = left.some(function(entry) { return entry.Origin === server.Origin; });
      cleaning.push(server.Id);
      runAt(server.Origin, "jmpForgetServer", [server.Id, keepOrigin], function(result) {
        cleaning.splice(cleaning.indexOf(server.Id), 1);
        var deletedIndex = deletedNow.indexOf(server.Id);
        if (deletedIndex >= 0)
          deletedNow.splice(deletedIndex, 1);
        if (result !== null)
          removePending(function(entry) { return entry.Id === server.Id; });
        else if (deletedIndex >= 0 && webView)
          // Tell the user on the page where they deleted it
          webView.runJavaScript("if (window.jmpToast) window.jmpToast('Some data of the deleted server will be removed at the next start');");
      });
    });
  }

  function removePending(isDone)
  {
    var pending = list("pendingServerCleanup");
    var left = pending.filter(function(server) { return !isDone(server); });
    if (left.length !== pending.length)
      store.pendingServerCleanup = JSON.stringify(left);
  }

  // done gets the result as text, or null if it didn't run
  function runAt(origin, func, args, done)
  {
    queue.push({ id: ++lastTaskId, origin: origin, func: func, args: args, done: done });
    next();
  }

  function next()
  {
    if (task !== null || queue.length === 0)
      return;
    task = queue.shift();
    // serverSwitch.js skips this path. The data: icon avoids a /favicon.ico request.
    page.loadHtml("<html><head><link rel=\"icon\" href=\"data:,\"></head><body></body></html>",
                  task.origin + "/jellyfin-desktop-storage");
    timeout.restart();
  }

  function finish(result, why)
  {
    if (result === null)
      console.warn("Origin storage: " + task.func + " for " + task.origin + " did not run (" + why + ")");
    var done = task.done;
    task = null;
    timeout.stop();
    done(result);
    next();
  }

  WebEngineView
  {
    id: page
    visible: false

    onLoadingChanged: function(loadingInfo)
    {
      if (root.task === null || root.task.started || loadingInfo.status === WebEngineView.LoadStartedStatus)
        return;
      if (loadingInfo.status !== WebEngineView.LoadSucceededStatus)
      {
        root.finish(null, "load status " + loadingInfo.status + " " + loadingInfo.errorString);
        return;
      }
      root.task.started = true;
      // Check the origin. runJavaScript() does not await promises; the page reports via its title.
      var call = "window." + root.task.func + "(" + JSON.stringify(root.task.args).slice(1, -1) + ")";
      runJavaScript("window.jmpTaskResult = '';" +
                    "(async () => { if (location.origin !== " + JSON.stringify(root.task.origin) + ") throw 0; return " + call + "; })()" +
                    "  .then(result => { window.jmpTaskResult = String(result); }, () => { })" +
                    "  .then(() => { document.title = 'jmp-task-" + root.task.id + "'; });");
    }

    // Task id in the title: ignore results of earlier tasks
    onTitleChanged:
    {
      if (root.task === null || title !== "jmp-task-" + root.task.id)
        return;
      var id = root.task.id;
      runJavaScript("window.jmpTaskResult", function(result) {
        if (root.task !== null && root.task.id === id)
          root.finish(result ? String(result) : null, "wrong origin or error");
      });
    }
  }

  Timer
  {
    id: timeout
    interval: 10000
    onTriggered: root.finish(null, "timeout")
  }
}
