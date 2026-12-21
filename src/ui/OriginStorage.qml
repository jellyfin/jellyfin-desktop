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
  // Origins tokens are being moved to. The main view waits with loading them:
  // a page there would save its server list over the new token.
  property var movingTo: []

  signal moved()

  Component.onCompleted:
  {
    known = list("knownServers");
    components.system.watchCookies(profile);
    // Older versions kept the tokens of all servers on one origin. They are moved once, when
    // the first list is known. A new install has no start server, so no old list.
    var firstList = store.knownServers === "";
    var legacy = firstList && store.tokenMigration === "" && startOrigin() !== "";
    // Stopped during the migration last time: not retried
    if (!firstList && store.tokenMigration === "")
      store.tokenMigration = "done";
    var host = function(origin) { return new URL(origin).hostname; };
    store.knownServersChanged.connect(function() {
      list("knownServers").forEach(function(entry) {
        var old = known.find(function(server) { return server.Id === entry.Id; });
        // Moved after a redirect by the same server: its token goes along. The Id is public,
        // so an https token stays if an http step could have sent it to another host.
        if (old && old.Origin !== entry.Origin && (!/^https:/.test(old.Origin) ||
            /^https:/.test(entry.Address) || host(old.Origin) === host(entry.Origin)))
          moveTokens(old.Origin, function(ok) { if (ok) forgetMoved(old); }, entry.Id);
      });
      forgetDeleted();
      if (!firstList)
        return;
      firstList = false;
      if (legacy)
        migrateTokens();
      else
        store.tokenMigration = "done";
    });
    cleanUp();
    if (legacy)
      readOldServers();
  }

  function list(key)
  {
    return JSON.parse(store[key] || "[]");
  }

  function isAt(url, origin)
  {
    return (url + "/").indexOf(origin + "/") === 0;
  }

  function isMovingTo(url)
  {
    return movingTo.some(function(origin) { return isAt(url, origin); });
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
      return !left.some(function(entry) { return entry.Id === server.Id && entry.Origin === server.Origin; });
    });
    known.forEach(function(server) {
      if (left.some(function(entry) { return entry.Id === server.Id; }))
        return;
      pending.push({ Id: server.Id, Origin: server.Origin });
      // Once, even if deleted again during cleanup
      if (deletedNow.indexOf(server.Id) < 0)
        deletedNow.push(server.Id);
      forgetOrigin(server.Origin, left);
    });
    known = left;
    // Kept until cleaned, so at worst it is retried next start
    store.pendingServerCleanup = JSON.stringify(pending);
    cleanUp();
  }

  // Its token has been moved: clean the old origin like that of a deleted server
  function forgetMoved(server)
  {
    var left = list("knownServers");
    // Moved back, or the migration may still read it
    if (left.some(function(entry) { return entry.Id === server.Id && entry.Origin === server.Origin; }) ||
        store.tokenMigration === "")
      return;
    var pending = list("pendingServerCleanup");
    pending.push({ Id: server.Id, Origin: server.Origin });
    store.pendingServerCleanup = JSON.stringify(pending);
    forgetOrigin(server.Origin, left);
    cleanUp();
  }

  function forgetOrigin(origin, left)
  {
    // Skip if a remaining server shares the origin
    if (left.some(function(entry) { return entry.Origin === origin; }))
      return;
    // At next start (main.cpp): clearHttpCache() resets the profile network under the open page
    store.clearWebCachesAtStart = true;
    // Since Qt 6.8
    if (profile.listPermissionsForOrigin)
      profile.listPermissionsForOrigin(origin).forEach(function(permission) { permission.reset(); });
    // Cookies are per host, not per origin
    var host = new URL(origin).hostname;
    if (!left.some(function(entry) { return new URL(entry.Origin).hostname === host; }))
      components.system.deleteCookies(host);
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
          removePending(function(entry) { return entry.Id === server.Id && entry.Origin === server.Origin; });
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

  // Each origin of the first list is read once and its tokens of other servers are moved to
  // theirs. Whatever fails stays; the user logs in again there. Local storage only.
  function migrateTokens()
  {
    // Any of them may hold tokens: the start server may have changed
    var sources = [];
    list("knownServers").forEach(function(entry) {
      if (sources.indexOf(entry.Origin) < 0)
        sources.push(entry.Origin);
    });
    var left = sources.length;
    sources.forEach(function(source) {
      moveTokens(source, function() {
        if (--left === 0)
          store.tokenMigration = "done";
      });
    });
    if (left === 0)
      store.tokenMigration = "done";
  }

  // Only the token of server id, if given
  function moveTokens(source, done, id)
  {
    // Before the page that checked the server can navigate there
    var targets = list("knownServers").filter(function(entry) { return entry.Origin !== source && (!id || entry.Id === id); })
        .map(function(entry) { return entry.Origin; });
    movingTo = movingTo.concat(targets);
    var finished = function(ok) {
      targets.forEach(function(origin) { movingTo.splice(movingTo.indexOf(origin), 1); });
      done(ok);
      root.moved();
    };
    runAt(source, "jmpReadTokens", [], function(result) {
      if (result === null)
      {
        finished(false);
        return;
      }
      var servers = list("knownServers");
      var moved = [];
      var saved = true;
      JSON.parse(result).forEach(function(server) {
        // Only to the origin the list has for that server, so a planted record can't pick it
        var entry = servers.find(function(known) { return known.Id === server.Id; });
        if (!entry || entry.Origin === source || (id && id !== entry.Id))
          return;
        // jmpSaveLogin keeps a token already there: it is newer
        runAt(entry.Origin, "jmpSaveLogin", [entry, server.AccessToken, server.UserId], function(written) {
          if (written !== null)
            moved.push({ Id: server.Id, AccessToken: server.AccessToken });
          else
            saved = false;
        });
      });
      // Tasks run in order, so moved is complete by now
      runAt(source, "jmpDropTokens", [moved], function(dropped) { finished(saved && dropped !== null); });
    });
  }

  function startOrigin()
  {
    try { return new URL(String(components.settings.value("main", "userWebClient"))).origin; } catch (e) { return ""; }
  }

  // First start: read the old list from the start server's origin, which works while it is down
  function readOldServers()
  {
    runAt(startOrigin(), "jmpReadOldServers", [], function(result) {
      var servers = result === null ? [] : JSON.parse(result);
      // Skip if a page saved the list meanwhile, or a server page is open (it saves its own)
      if (servers.length === 0 || store.knownServers !== "" ||
          (webView && /^https?:/.test(String(webView.url))))
        return;
      // The first list: starts migrateTokens()
      store.addAndRemove(result);
    });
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
