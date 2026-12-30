import assert from "assert/strict";
import { readFileSync } from "fs";
import { runInNewContext } from "vm";

const player = readFileSync(new URL("./player.js", import.meta.url), "utf8");
const video = "https://www.youtube.com/embed/123456789ab?start=8#t";
const alternate = video.replace("youtube.com", "youtube-nocookie.com");

function frame(href, ads = true, recovery = true, referrer = "") {
    const navigations = [];
    const location = new URL(href);
    location.replace = url => navigations.push(url);
    location.reload = () => navigations.push("reload");
    const window = {
        addEventListener(event, listener) {
            assert.equal(event, "load");
            this.load = listener;
        },
    };
    class PlayerResponse extends Response {}
    runInNewContext(`;${player}(${ads},${recovery});`, { location, window, document: { referrer }, Response: PlayerResponse, URL });
    return {
        response(url, body) {
            return Object.defineProperty(new PlayerResponse(body), "url", { value: url });
        },
        finish(status) {
            window.ytcfg = { get: () => ({ embedded_player_response: JSON.stringify({ previewPlayabilityStatus: status }) }) };
            window.load?.();
            return navigations;
        },
    };
}

{
    const { response } = frame(video);
    const api = "https://www.youtube.com/youtubei/v1/";
    const raw = '{ "video": 7, "adSlots": [], "adPlacements": [], "playerAds": [] }';
    assert.deepEqual(await response(api + "player?key=x", raw).json(), { video: 7 });
    const nested = { endpoint: { watchEndpoint: { unserializedPrefetchData: { playerResponse: JSON.parse(raw) } } } };
    const text = await response(api + "navigation/resolve_url", JSON.stringify(nested)).text();
    assert.deepEqual(JSON.parse(text).endpoint.watchEndpoint.unserializedPrefetchData.playerResponse, { video: 7 });
    assert.equal(await response(api + "player_other", raw).text(), raw);
    assert.equal(await response("https://example.org/youtubei/v1/player", raw).text(), raw);
    assert.equal(await response(api + "player", "bad JSON").text(), "bad JSON");
    assert.equal(await frame(video, false).response(api + "player", raw).text(), raw);
    assert.equal(await frame("https://example.org/embed/123456789ab").response(api + "player", raw).text(), raw);
}

{
    const denied = { errorCode: "PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED" };
    const interstitialViewModel = { description: { content: "?feature=emb_err_woyt" } };
    const errorScreen = { playerInterstitialRenderer: { content: { interstitialViewModel } } };
    assert.deepEqual(frame(video).finish({ status: "UNPLAYABLE", errorScreen }), [alternate]);
    assert.deepEqual(frame(video).finish({ status: "UNPLAYABLE" }), []);
    assert.deepEqual(frame(video).finish({ status: "OK" }), []);
    assert.deepEqual(frame(video, false).finish(denied), [alternate]);
    assert.deepEqual(frame(video, true, false).finish(denied), []);
    assert.deepEqual(frame(video.replace("123456789ab", "short")).finish(denied), []);
    assert.deepEqual(frame(alternate, true, true, video).finish(denied), ["reload"]);
    assert.deepEqual(frame(alternate, true, true, alternate).finish(denied), []);
}
