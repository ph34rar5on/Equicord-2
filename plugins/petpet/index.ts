import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, sendBotMessage } from "@api/Commands";
import { canvas, decode, encodeGif } from "@api/Images";
import { RestAPI } from "@api/RestAPI";
import { migratePluginSettings } from "@api/Settings";
import { DraftType, PermissionStore, UploadAttachmentStore, UploadManager, UserStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import definePlugin from "@utils/types";

const FRAMES = 10;
const DEFAULT_DELAY = 20;
const DEFAULT_RESOLUTION = 128;
const MAX_RESOLUTION = 1024;

let hands: Promise<Equicord.ImageFrame[]> | undefined;

async function fetchBytes(url: string): Promise<Uint8Array> {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`Could not load ${url} (${response.status})`);
    return response.bytes();
}

function loadHands() {
    hands ??= Promise.all(Array.from({ length: FRAMES }, async (_, i) =>
        fetchBytes(`https://raw.githubusercontent.com/VenPlugs/petpet/main/frames/pet${i}.gif`)
    )).then(async files => {
        const frames: Equicord.ImageFrame[] = [];
        for (const file of files) frames.push((await decode(file))[0]);
        return frames;
    });
    hands.catch(() => hands = undefined);
    return hands;
}

async function avatarUrl(id: string): Promise<string> {
    const user = UserStore.getUser(id) ?? (await RestAPI.get(`/users/${id}`)).body;
    return user.avatar
        ? `https://cdn.discordapp.com/avatars/${id}/${user.avatar}.png?size=256`
        : `https://cdn.discordapp.com/embed/avatars/${Number(BigInt(id) >> 22n) % 6}.png`;
}

async function resolveImage(args: Equicord.CommandArgument[], channelId: string): Promise<Uint8Array | undefined> {
    const upload = UploadAttachmentStore.getUpload(channelId, "image", DraftType.SlashCommand);
    if (upload) {
        try {
            if (!upload.isImage) throw new Error("Upload is not an image");
            return await upload.item.file.bytes();
        } finally {
            UploadManager.clearAll(channelId, DraftType.SlashCommand);
        }
    }
    const url = findOption<string>(args, "url");
    if (url) return fetchBytes(url);
    const user = findOption<string>(args, "user");
    if (user) return fetchBytes(await avatarUrl(user));
}

async function renderPetPet(image: Equicord.ImageFrame, resolution: number, delay: number): Promise<Uint8Array> {
    const frames: Equicord.ImageFrame[] = [];
    for (const [i, hand] of (await loadHands()).entries()) {
        const j = i < FRAMES / 2 ? i : FRAMES - i;
        const width = 0.8 + j * 0.02;
        const height = 0.8 - j * 0.05;
        const frame = await canvas(resolution, resolution, [
            {
                image,
                x: Math.round(((1 - width) * 0.5 + 0.1) * resolution),
                y: Math.round((1 - height - 0.08) * resolution),
                width: Math.round(width * resolution),
                height: Math.round(height * resolution),
            },
            { image: hand, x: 0, y: 0, width: resolution, height: resolution },
        ]);
        frames.push({ ...frame, delay });
    }
    return encodeGif(frames);
}

async function sendGif(channelId: string, gif: Uint8Array) {
    const { body } = await RestAPI.post<{ attachments: { upload_url: string; upload_filename: string; }[]; }>({
        url: `/channels/${channelId}/attachments`,
        body: { files: [{ id: "0", filename: "petpet.gif", file_size: gif.length }] },
    });
    const [upload] = body.attachments;
    const { ok, status } = await fetch(upload.upload_url, { method: "PUT", body: gif });
    if (!ok) throw new Error(`Could not upload the GIF (${status})`);
    await RestAPI.post({
        url: `/channels/${channelId}/messages`,
        body: { attachments: [{ id: "0", filename: "petpet.gif", uploaded_filename: upload.upload_filename }] },
    });
}

migratePluginSettings("PetPet", "petpet");

definePlugin({
    name: "PetPet",
    description: "Adds a /petpet slash command to create headpet gifs from any image",
    tags: ["Fun", "Commands"],
    authors: [Devs.Ven, Devs.u32],
    isVencord: true,

    commands: [{
        inputType: ApplicationCommandInputType.BUILT_IN,
        name: "petpet",
        description: "Create a petpet gif. You can only specify one of the image options",
        options: [
            {
                name: "delay",
                description: "The delay between each frame in ms. Defaults to 20.",
                type: ApplicationCommandOptionType.INTEGER,
            },
            {
                name: "resolution",
                description: "Resolution for the gif. Defaults to 128, up to 1024.",
                type: ApplicationCommandOptionType.INTEGER,
            },
            {
                name: "image",
                description: "Image attachment to use",
                type: ApplicationCommandOptionType.ATTACHMENT,
            },
            {
                name: "url",
                description: "URL to fetch image from",
                type: ApplicationCommandOptionType.STRING,
            },
            {
                name: "user",
                description: "User whose avatar to use as image",
                type: ApplicationCommandOptionType.USER,
            },
        ],
        async execute(args, { channel }) {
            const reply = (content: string) => void sendBotMessage(channel.id, { content });
            if (channel.guild_id && !PermissionStore.can(PermissionsBits.ATTACH_FILES, channel)) return reply("You can't attach files in this channel.");
            const delay = findOption<number>(args, "delay", DEFAULT_DELAY);
            const resolution = findOption<number>(args, "resolution", DEFAULT_RESOLUTION);
            if (delay < 10) return reply("The delay has to be at least 10 ms.");
            if (resolution < 16 || resolution > MAX_RESOLUTION) return reply(`The resolution has to be from 16 to ${MAX_RESOLUTION}.`);

            const bytes = await resolveImage(args, channel.id);
            if (!bytes) return reply("No Image specified!");
            const [image] = await decode(bytes);
            await sendGif(channel.id, await renderPetPet(image, resolution, delay));
        },
    }],
});
