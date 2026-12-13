import type { Task, TaskPhase } from "./bridge";

const historyPhases: ReadonlySet<TaskPhase> = new Set([
	"completed",
	"failed",
	"cancelled",
	"interrupted",
]);

export function isHistory(task: Task): boolean {
	return historyPhases.has(task.phase);
}

export function bytes(value: number): string {
	if (!Number.isFinite(value) || value < 0) return "—";
	const units = ["B", "KB", "MB", "GB", "TB"];
	let number = value;
	let index = 0;
	while (number >= 1024 && index < units.length - 1) {
		number /= 1024;
		index += 1;
	}
	return `${new Intl.NumberFormat("zh-CN", {
		maximumFractionDigits: index === 0 ? 0 : 1,
	}).format(number)} ${units[index]}`;
}

export function duration(value: number | null): string | null {
	if (value === null || !Number.isFinite(value) || value < 0) return null;
	const seconds = Math.floor(value);
	const minutes = Math.floor(seconds / 60);
	const hours = Math.floor(minutes / 60);
	const rest = String(seconds % 60).padStart(2, "0");
	return hours > 0
		? `${hours}:${String(minutes % 60).padStart(2, "0")}:${rest}`
		: `${minutes}:${rest}`;
}

export function progress(value: number | null): number | null {
	if (value === null || !Number.isFinite(value)) return null;
	return Math.round(Math.min(1, Math.max(0, value)) * 100);
}

export function received(task: Task): string {
	return task.totalBytes === null
		? bytes(task.bytesReceived)
		: `${bytes(task.bytesReceived)} / ${bytes(task.totalBytes)}`;
}

export function errorText(error: unknown): string {
	return typeof error === "string" ? error : "操作未完成，请重试。";
}

export const phaseLabel: Record<TaskPhase, string> = {
	queued: "等待下载",
	downloading: "正在下载",
	merging: "正在合并",
	checking: "正在检查",
	completed: "已保存",
	failed: "下载失败",
	cancelled: "已取消",
	interrupted: "已中断",
};
