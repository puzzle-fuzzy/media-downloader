import { invoke, isTauri } from "@tauri-apps/api/core";

export type TaskPhase =
	| "queued"
	| "downloading"
	| "merging"
	| "checking"
	| "completed"
	| "failed"
	| "cancelled"
	| "interrupted";

export interface Task {
	id: string;
	title: string;
	phase: TaskPhase;
	bytesReceived: number;
	totalBytes: number | null;
	progress: number | null;
	error: string | null;
	createdAt: string;
	fileName: string | null;
	fileSize?: number | null;
	durationSeconds: number | null;
}

export interface Snapshot {
	folderLabel: string;
	tools: { ffmpeg: boolean; ffprobe: boolean };
	tasks: Task[];
}

export interface Variant {
	id: string;
	label: string;
	width: number | null;
	height: number | null;
	bandwidth: number | null;
}

export interface Preview {
	id: string;
	title: string;
	durationSeconds: number | null;
	variants: Variant[];
}

export interface Bridge {
	snapshot(): Promise<Snapshot>;
	preview(source: string): Promise<Preview>;
	start(previewId: string, variantId: string): Promise<string>;
	cancel(taskId: string): Promise<void>;
	chooseFolder(): Promise<Snapshot>;
	openFile(taskId: string): Promise<void>;
	revealFile(taskId: string): Promise<void>;
}

async function call<T>(
	command: string,
	args: Record<string, unknown> = {},
): Promise<T> {
	// 只给隔离验收构建接入真实 Rust 核心；生产应用始终走 Tauri 具名命令。
	if (import.meta.env.MODE === "acceptance") {
		const response = await fetch(`/api/${command}`, {
			method: "POST",
			headers: { "content-type": "application/json" },
			body: JSON.stringify(args),
			credentials: "omit",
			cache: "no-store",
		});
		const body: unknown = await response.json();
		if (!response.ok) {
			throw typeof body === "object" &&
				body !== null &&
				"error" in body &&
				typeof body.error === "string"
				? body.error
				: "操作未完成，请重试。";
		}
		return body as T;
	}
	if (!isTauri()) throw "请通过媒体下载桌面应用打开此页面。";
	return invoke<T>(command, args);
}

export const bridge: Bridge = {
	snapshot: () => call("get_snapshot"),
	preview: (source) => call("preview_download", { source }),
	start: (previewId, variantId) =>
		call("start_download", { previewId, variantId }),
	cancel: (taskId) => call("cancel_download", { taskId }),
	chooseFolder: () => call("choose_folder"),
	openFile: (taskId) => call("open_file", { taskId }),
	revealFile: (taskId) => call("reveal_file", { taskId }),
};
