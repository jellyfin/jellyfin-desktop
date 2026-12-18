window.jmpGetServerCandidates = (input) => {
    let server = input.trim();
    if (!/^https?:\/\//i.test(server)) {
        server = 'http://' + server;
    }

    let parsed;
    try {
        parsed = new URL(server);
    } catch (e) {
        return [server];
    }

    const hasExplicitPort = /^https?:\/\/[^/]+:\d+(?:[/?#]|$)/i.test(server);
    if (parsed.port || hasExplicitPort) {
        return [parsed.toString()];
    }

    const withPort = (protocol, port) => {
        const candidate = new URL(parsed.toString());
        candidate.protocol = protocol;
        candidate.port = port;
        return candidate.toString();
    };

    const candidates = [parsed.toString()];
    if (parsed.protocol === 'http:') {
        candidates.push(withPort('http:', '8096'));
        candidates.push(withPort('https:', '8920'));
    } else {
        candidates.push(withPort('https:', '8920'));
        candidates.push(withPort('http:', '8096'));
    }
    return candidates;
};

window.jmpCheckServerConnectivity = (() => {
    let activeController = null;

    const checkFunc = async function(url) {
        // Abort any in-progress check
        if (activeController) {
            activeController.abort();
        }

        // Wait for API
        let attempts = 0;
        while (!window.api && attempts < 50) {
            await new Promise(resolve => setTimeout(resolve, 100));
            attempts++;
        }
        if (!window.api) {
            throw new Error('WebChannel not available');
        }

        // Create abort controller for this check
        const controller = new AbortController();
        activeController = controller;

        return new Promise((resolve, reject) => {
            // Handle abort
            controller.signal.addEventListener('abort', () => {
                if (handler) {
                    window.api.system.serverConnectivityResult.disconnect(handler);
                }
                reject(new Error('Connection cancelled'));
            });

            let handler = (resultUrl, success, result) => {
                if (resultUrl === url && !controller.signal.aborted) {
                    window.api.system.serverConnectivityResult.disconnect(handler);
                    handler = null;
                    if (activeController === controller) {
                        activeController = null;
                    }
                    if (success) {
                        resolve(result);
                    } else {
                        reject(new Error(result || 'Connection failed'));
                    }
                }
            };

            window.api.system.serverConnectivityResult.connect(handler);
            window.api.system.checkServerConnectivity(url);
        });
    };

    // Expose abort function for cancellation
    checkFunc.abort = () => {
        if (activeController) {
            activeController.abort();
            activeController = null;
        }
    };

    return checkFunc;
})();

window.jmpFetchPage = (() => {
    let fetchInProgress = false;

    return async function(url) {
        if (fetchInProgress) {
            throw new Error('Page fetch already in progress');
        }

        // Wait for API
        let attempts = 0;
        while (!window.api && attempts < 50) {
            await new Promise(resolve => setTimeout(resolve, 100));
            attempts++;
        }
        if (!window.api) {
            throw new Error('WebChannel not available');
        }

        fetchInProgress = true;

        return new Promise((resolve, reject) => {
            const handler = (html, finalUrl, hadCSP) => {
                window.api.system.pageContentReady.disconnect(handler);
                fetchInProgress = false;
                resolve({ html, finalUrl, hadCSP });
            };
            window.api.system.pageContentReady.connect(handler);
            window.api.system.fetchPageForCSPWorkaround(url);
        });
    };
})();
