import { pickFiles } from "@api/Files";
import { decode } from "@api/Images";
import { DraftType, UploadAttachmentStore, UploadManager } from "@api/Stores";

export async function commandImage(channelId: string): Promise<Equicord.ImageFrame | undefined> {
    return (await commandImageFrames(channelId))?.frames[0];
}

export async function commandImageFrames(channelId: string) {
    const upload = UploadAttachmentStore.getUpload(channelId, "image", DraftType.SlashCommand);
    if (!upload) {
        const files = await pickFiles({ accept: ".png,.jpg,.jpeg,.webp,.gif" });
        if (!files?.length) return;
        return { name: files[0].name, frames: await decode(files[0].bytes) };
    }
    try {
        if (!upload.isImage) throw new Error("Upload is not an image.");
        return { name: upload.filename, frames: await decode(await upload.item.file.bytes()) };
    } finally {
        if (UploadAttachmentStore.getUpload(channelId, "image", DraftType.SlashCommand) === upload) {
            UploadManager.clearAll(channelId, DraftType.SlashCommand);
        }
    }
}
