((blockAds, fixBlockedEmbeds) => {
    if (!/^https:\/\/www\.youtube(?:-nocookie)?\.com\/embed\//.test(location.href)) return;
    const key = Symbol.for("Equicord.BetterYouTubeEmbeds");
    if (window[key]) return;
    window[key] = true;

    if (blockAds) {
        const { text, json } = Response.prototype;
        function isPlayer(url) {
            return url.startsWith(location.origin + "/") &&
                /^\/youtubei\/v1\/(?:player|navigation\/resolve_url)(?:\?|$)/.test(url.slice(location.origin.length));
        }
        function filter(data) {
            const player = data?.endpoint?.watchEndpoint?.unserializedPrefetchData?.playerResponse ?? data;
            if (!player || typeof player !== "object") return false;
            let changed = false;
            for (const field of ["adSlots", "adPlacements", "playerAds"]) {
                if (Object.hasOwn(player, field)) {
                    delete player[field];
                    changed = true;
                }
            }
            return changed;
        }
        Response.prototype.json = async function () {
            const data = await json.call(this);
            if (isPlayer(this.url)) filter(data);
            return data;
        };
        Response.prototype.text = async function () {
            const raw = await text.call(this);
            if (!isPlayer(this.url)) return raw;
            try {
                const data = JSON.parse(raw);
                return filter(data) ? JSON.stringify(data) : raw;
            } catch {
                return raw;
            }
        };
    }

    if (!fixBlockedEmbeds || !/^\/embed\/[\w-]{11}$/.test(location.pathname)) return;
    window.addEventListener("load", () => {
        let status;
        try {
            const vars = window.ytcfg?.get("PLAYER_VARS");
            status = JSON.parse(vars?.embedded_player_response).previewPlayabilityStatus;
        } catch {
            return;
        }
        const denied = status?.errorCode === "PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED";
        if (location.hostname === "www.youtube-nocookie.com") {
            if (denied && document.referrer.startsWith("https://www.youtube.com/")) location.reload();
            return;
        }
        const view = status?.errorScreen?.playerInterstitialRenderer?.content?.interstitialViewModel;
        if (denied || (status?.status === "UNPLAYABLE" && view?.description?.content?.includes("feature=emb_err_woyt"))) {
            const target = new URL(location.href);
            target.hostname = "www.youtube-nocookie.com";
            location.replace(target.href);
        }
    }, { once: true });
})
