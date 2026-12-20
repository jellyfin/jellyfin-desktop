// jellyfin-web can switch to another server inside the page. The app follows the switch:
// it checks the new server like on first connect, stops the playback, closes the idle
// connections of the app and loads the web client again. Loading the page again closes its
// WebSocket and its requests to the old server.
(() => {
    const credentialsKey = 'jellyfin_credentials';
    const setItem = Storage.prototype.setItem;

    if (!/^https?:$/.test(location.protocol) || document.contentType !== 'text/html') return;

    // Prefer the address the user typed
    const addressOf = (server) => server.ManualAddress || server.RemoteAddress || server.LocalAddress;
    // jellyfin-web keeps its servers and logins in the local storage of the page
    const readServers = () => {
        try {
            const servers = JSON.parse(localStorage.getItem(credentialsKey)).Servers;
            return Array.isArray(servers) ? servers : [];
        } catch (e) {
            return [];
        }
    };
    // jellyfin-web marks a server as used when it connects to it, before the login
    const mostRecent = (servers) => servers.reduce((best, server) =>
        (server.DateLastAccessed || 0) > ((best && best.DateLastAccessed) || 0) ? server : best, null);

    let current = (mostRecent(readServers()) || {}).Id;
    let newest = (mostRecent(readServers()) || {}).DateLastAccessed || 0;
    let attempt = 0;

    const switchTo = async (server, previous) => {
        const check = ++attempt;
        const address = addressOf(server);
        console.log("Server switch: checking", address);
        try {
            await window.initCompleted;
            await window.jmpCheckServerConnectivity(address);
        } catch (e) {
            console.error("Server switch: connectivity check failed:", e);
            if (check === attempt) current = previous;
            return;
        }
        if (check !== attempt) return;

        // Stop through jellyfin-web so the old server gets the report
        const playbackManager = window.jmpPlaybackManager;
        if (playbackManager && playbackManager.isPlaying()) {
            await playbackManager.stop();
            await new Promise(resolve => setTimeout(resolve, 500));
        }

        await new Promise(resolve => window.api.system.resetConnections(resolve));
        location.reload();
    };

    // jellyfin-web saves its list when a server is added, selected or deleted
    Storage.prototype.setItem = function(key) {
        setItem.apply(this, arguments);
        if (this !== localStorage || key !== credentialsKey) return;

        const server = mostRecent(readServers());
        if (!server || server.DateLastAccessed <= newest) return;
        newest = server.DateLastAccessed;
        if (server.Id === current) return;
        const previous = current;
        current = server.Id;
        // The first connect of the page is not a switch
        if (previous) switchTo(server, previous);
    };
})();
