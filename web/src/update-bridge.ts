import { invoke, isTauri } from "@tauri-apps/api/core";

export type UpdatePhase =
	| "unconfigured"
	| "idle"
	| "checking"
	| "upToDate"
	| "available"
	| "downloading"
	| "installing"
	| "restarting"
	| "failed";

export interface UpdateSnapshot {
	currentVersion: string;
	phase: UpdatePhase;
	version: string | null;
	notes: string | null;
	downloadedBytes: number;
	totalBytes: number | null;
	message: string | null;
}

export interface UpdateBridge {
	snapshot(): Promise<UpdateSnapshot>;
	check(): Promise<UpdateSnapshot>;
	install(): Promise<UpdateSnapshot>;
}

async function call(command: string): Promise<UpdateSnapshot> {
	// 隔离验收服务同样返回真实配置状态，不提供伪造更新或安装的网页回退。
	if (import.meta.env.MODE === "acceptance") {
		const response = await fetch(`/api/${command}`, {
			method: "POST",
			headers: { "content-type": "application/json" },
			body: "{}",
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
				: "暂时无法读取更新状态，请重试。";
		}
		return body as UpdateSnapshot;
	}
	if (!isTauri()) throw "请通过媒体下载桌面应用检查更新。";
	return invoke<UpdateSnapshot>(command);
}

export const updateBridge: UpdateBridge = {
	snapshot: () => call("update_snapshot"),
	check: () => call("check_update"),
	install: () => call("install_update"),
};
