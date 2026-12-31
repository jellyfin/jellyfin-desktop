// Follow jellyfin-web's in-page server switch by loading the new server's own web client.
// The app keeps the server list; tokens stay in each origin's storage.
(() => {
    const credentialsKey = 'jellyfin_credentials';
    const setItem = Storage.prototype.setItem;

    const parse = (text) => {
        try {
            return JSON.parse(text);
        } catch (e) {
            return null;
        }
    };
    const originOf = (url) => {
        try {
            return new URL(url).origin;
        } catch (e) {
            return null;
        }
    };
    // Prefer the address the user typed
    const addressOf = (server) => server.ManualAddress || server.RemoteAddress || server.LocalAddress;
    // Like the entries of the app's list
    const entryOf = (server, address) => ({ Id: server.Id, Name: server.Name, Address: address, Origin: originOf(address) });
    // Servers sharing an origin (host/a, host/b) share local storage, tokens included
    const isOwn = (server) => (server.Origin || originOf(addressOf(server))) === location.origin;
    const baseOf = (url) => {
        const index = url.pathname.toLowerCase().lastIndexOf('/web');
        return url.origin + (index >= 0 ? url.pathname.slice(0, index) : url.pathname).replace(/\/+$/, '');
    };
    // Where its page is: the origin may follow a redirect, the path stays
    const pageAddress = (entry) => {
        const url = new URL(entry.Address);
        return entry.Origin + baseOf(url).slice(url.origin.length);
    };
    // Own server: calls from an https page to its typed http address would be blocked
    const withoutToken = (entry) => ({ Id: entry.Id, Name: entry.Name, ManualAddress: isOwn(entry) ? pageAddress(entry) : entry.Address, DateLastAccessed: 0 });
    // No id until jellyfin-web has reached the server
    const withId = (servers) => servers.filter(server => server.Id);
    const listOf = (servers) => withId(servers).map(server => entryOf(server, addressOf(server)));

    const readCredentials = () => parse(localStorage.getItem(credentialsKey)) || {};
    const readServers = () => readCredentials().Servers || [];
    // Original setItem: don't trigger our hook below
    const writeServers = (servers) => {
        const credentials = readCredentials();
        credentials.Servers = servers;
        setItem.call(localStorage, credentialsKey, JSON.stringify(credentials));
    };

    // Also run in OriginStorage.qml's hidden page
    window.jmpForgetServer = async (serverId, keepOrigin) => {
        if (keepOrigin) {
            const servers = readServers();
            const server = servers.find(entry => entry.Id === serverId) || {};
            for (const key of Object.keys(localStorage)) {
                if (key.includes(serverId) || (server.UserId && key.includes(server.UserId))) {
                    localStorage.removeItem(key);
                }
            }
            writeServers(servers.filter(entry => entry.Id !== serverId));
            return;
        }
        localStorage.clear();
        for (const cookie of document.cookie.split(';')) {
            document.cookie = cookie.split('=')[0] + '=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/';
        }
        for (const database of (indexedDB.databases ? await indexedDB.databases() : [])) {
            indexedDB.deleteDatabase(database.name);
        }
        // Secure origins only
        for (const name of (window.caches ? await caches.keys() : [])) {
            await caches.delete(name);
        }
        // getRegistrations() throws in the hidden page. main.cpp clears them at next start.
        if (navigator.serviceWorker && location.pathname !== '/jellyfin-desktop-storage') {
            for (const worker of await navigator.serviceWorker.getRegistrations()) {
                await worker.unregister();
            }
        }
    };

    // Token migration: older versions kept all tokens on the first server's origin.
    // Only OriginStorage.qml runs these, in its hidden page.
    window.jmpSaveLogin = (entry, token, userId) => {
        const servers = readServers();
        const saved = servers.find(server => server.Id === entry.Id);
        // A saved token is kept: it is newer
        if (!saved) {
            servers.push({ ...withoutToken(entry), AccessToken: token, UserId: userId });
        } else if (!saved.AccessToken) {
            Object.assign(saved, { AccessToken: token, UserId: userId });
        }
        writeServers(servers);
    };
    window.jmpReadTokens = () => JSON.stringify(readServers().filter(server => server.AccessToken)
        .map(server => ({ Id: server.Id, AccessToken: server.AccessToken, UserId: server.UserId })));
    window.jmpDropTokens = (moved) => {
        const servers = readServers();
        for (const server of servers) {
            if (moved.some(entry => entry.Id === server.Id && entry.AccessToken === server.AccessToken)) {
                delete server.AccessToken;
                delete server.UserId;
            }
        }
        writeServers(servers);
    };
    // Lets migration build the server list while the start server is down
    window.jmpReadOldServers = () => JSON.stringify(listOf(readServers()));

    // Injected by webview.qml
    const state = window.jmpServerState;
    delete window.jmpServerState;
    if (!/^https?:$/.test(location.protocol) || document.contentType !== 'text/html') return;
    if (location.pathname === '/jellyfin-desktop-storage') return;

    // Empty: never saved. "[]": all servers deleted.
    let known = parse(state.knownServers);
    // Deleted servers not cleaned up yet
    const deleted = parse(state.pendingServerCleanup) || [];
    // Until the migration is done, tokens of other servers stay in this page's list
    const migrating = !state.tokenMigration;

    const saved = readServers();
    const firstStart = !known;
    if (firstStart) {
        known = listOf(saved);
    }
    const knownEntry = (id) => known.find(entry => entry.Id === id);
    // Deleted elsewhere: drop stale data. Id-less entries never count.
    const isDeleted = (server) => !!server.Id && !knownEntry(server.Id);
    for (const server of saved.filter(isOwn).concat(deleted.filter(isOwn))) {
        if (isDeleted(server)) {
            window.jmpForgetServer(server.Id, known.some(entry => isOwn(entry) && entry.Id !== server.Id));
        }
    }
    const own = saved.filter(server => isOwn(knownEntry(server.Id) || server) && !isDeleted(server));
    for (const entry of known.filter(isOwn)) {
        const server = own.find(server => server.Id === entry.Id);
        // First visit after a switch
        if (!server) {
            own.push({ ...withoutToken(entry), DateLastAccessed: Date.now() });
        } else if (originOf(server.ManualAddress) !== location.origin) {
            // Saved with the typed address before a redirect
            server.ManualAddress = pageAddress(entry);
        }
    }
    const others = known.filter(entry => !isOwn(entry));
    const rest = others.map(entry => {
        const old = saved.find(server => server.Id === entry.Id);
        return migrating && old && old.AccessToken ? { ...old, DateLastAccessed: 0 } : withoutToken(entry);
    });
    // An empty list makes jellyfin-web connect to the page's own server
    writeServers(own.length || rest.some(server => server.AccessToken) ? own.concat(rest) : []);

    const settings = async () => {
        await window.initCompleted;
        return window.jmpInfo.settings.main;
    };

    // The app adds new servers and drops missing ones; it never changes a known entry for a page
    const report = (list) => window.api.system.reportServers(JSON.stringify(list));

    let ownSaved = withId(own).length > 0;
    const saveKnownServers = async (servers) => {
        const list = withId(servers).map(server => knownEntry(server.Id) || entryOf(server, addressOf(server)));
        // Others aren't in this page's list yet
        if (!own.length) {
            list.push(...others.filter(entry => !list.some(server => server.Id === entry.Id)));
        }
        const hasOwn = list.some(isOwn);
        const changed = JSON.stringify(list) !== JSON.stringify(known);
        known = list;
        const main = await settings();
        if (changed) {
            report(list);
        }
        if (ownSaved && !hasOwn) {
            // This page's server was deleted: start elsewhere next time
            main.userWebClient = list.length ? list[0].Address : '';
        } else if (!ownSaved && hasOwn && originOf(main.userWebClient) !== location.origin) {
            // Added again
            main.userWebClient = list.find(isOwn).Address;
        }
        ownSaved = hasOwn;
    };
    if (firstStart && known.length) {
        settings().then(() => report(known));
    }

    const mostRecent = (servers) => servers.reduce((best, server) =>
        (server.DateLastAccessed || 0) > ((best && best.DateLastAccessed) || 0) ? server : best, null);

    let current = (mostRecent(own) || {}).Id;
    let newest = (mostRecent(own) || {}).DateLastAccessed || 0;
    let attempt = 0;

    const switchTo = async (server, previous) => {
        const check = ++attempt;
        const address = knownEntry(server.Id).Address;
        console.log("Server switch: checking", address);
        let resolved, id;
        const onResult = (url, success, result, serverId) => { if (url === address) id = serverId; };
        try {
            await window.initCompleted;
            window.api.system.serverConnectivityResult.connect(onResult);
            resolved = new URL(await window.jmpCheckServerConnectivity(address));
        } catch (e) {
            console.error("Server switch: connectivity check failed:", e);
            if (check === attempt) current = previous;
            return;
        } finally {
            if (window.api) window.api.system.serverConnectivityResult.disconnect(onResult);
        }
        if (check !== attempt) return;
        // The app keeps the old origin then, so this page would not be the server's own
        if (resolved.origin !== knownEntry(server.Id).Origin && id !== server.Id) {
            console.warn("Server switch: staying here,", address, "redirects to another server at", resolved.origin);
            current = previous;
            return;
        }

        // Stop through jellyfin-web so the old server gets the report
        const playbackManager = window.jmpPlaybackManager;
        if (playbackManager && playbackManager.isPlaying()) {
            await playbackManager.stop();
            await new Promise(resolve => setTimeout(resolve, 500));
        }

        // Compare paths too: servers can share an origin
        const samePage = baseOf(resolved) === baseOf(location);
        const main = await settings();
        // Start from this server next time
        main.userWebClient = address;

        await new Promise(resolve => window.api.system.resetConnections(resolve));
        if (samePage) {
            location.reload();
        } else {
            // Keep the old server's page out of the history
            location.replace(resolved.href);
        }
    };

    // jellyfin-web writes this on add, select, rename and delete, and on connect before login
    Storage.prototype.setItem = function(key) {
        setItem.apply(this, arguments);
        if (this !== localStorage || key !== credentialsKey) return;

        const servers = readServers();
        saveKnownServers(servers);

        const server = mostRecent(servers);
        if (!server || server.DateLastAccessed <= newest) return;
        newest = server.DateLastAccessed;
        if (server.Id === current) return;
        const previous = current;
        current = server.Id;
        // Connecting to this page's own server is not a switch
        if (previous || !isOwn(server)) switchTo(server, previous);
    };
})();
