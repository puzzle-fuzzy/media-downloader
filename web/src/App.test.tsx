import "./test-setup";
import { afterEach, describe, expect, mock, test } from "bun:test";
import { act } from "react";
import type { Root } from "react-dom/client";
import { App } from "./App";
import type { Bridge, Preview, Snapshot, Task } from "./bridge";

// DOM 环境建立后再加载 renderer，避免其输入事件能力检测发生在 Node 环境。
const { createRoot } = await import("react-dom/client");

const snapshot: Snapshot = {
	folderLabel: "下载 / Media Downloader",
	tools: { ffmpeg: true, ffprobe: true },
	tasks: [],
};
const preview: Preview = {
	id: "preview-one",
	title: "测试媒体.mp4",
	durationSeconds: 12,
	variants: [
		{
			id: "original",
			label: "原始版本",
			width: null,
			height: null,
			bandwidth: null,
		},
	],
};
let root: Root | null = null;
let container: HTMLDivElement;

function fake(overrides: Partial<Bridge> = {}): Bridge {
	return {
		snapshot: async () => structuredClone(snapshot),
		preview: async () => structuredClone(preview),
		start: async () => "task-one",
		cancel: async () => {},
		chooseFolder: async () => structuredClone(snapshot),
		openFile: async () => {},
		revealFile: async () => {},
		...overrides,
	};
}

async function render(source: Bridge) {
	container = document.createElement("div");
	document.body.append(container);
	await act(async () => {
		root = createRoot(container);
		root.render(<App source={source} />);
	});
}

async function input(value: string) {
	await act(async () => {
		const field = container.querySelector<HTMLInputElement>("#source")!;
		const setter = Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)!.set!;
		setter.call(field, value);
		field.dispatchEvent(new Event("input", { bubbles: true }));
	});
}

async function submit(times = 1) {
	await act(async () => {
		const form = container.querySelector("form")!;
		for (let index = 0; index < times; index += 1) {
			form.dispatchEvent(
				new Event("submit", { bubbles: true, cancelable: true }),
			);
		}
	});
}

function button(text: string): HTMLButtonElement {
	const found = Array.from(container.querySelectorAll("button")).find((item) =>
		item.textContent?.includes(text),
	);
	if (!found) throw new Error(`找不到按钮：${text}`);
	return found;
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	container?.remove();
});

describe("媒体下载流程", () => {
	test("解析失败保留输入并显示可恢复错误", async () => {
		const parse = mock(async () => {
			throw "来源已过期，请重新获取链接。";
		});
		await render(fake({ preview: parse }));
		await input("https://media.example/expired.mp4");
		await submit();
		expect(parse).toHaveBeenCalledWith("https://media.example/expired.mp4");
		expect(container.querySelector<HTMLInputElement>("#source")!.value).toBe(
			"https://media.example/expired.mp4",
		);
		expect(container.querySelector('[role="alert"]')?.textContent).toContain(
			"来源已过期",
		);
		expect(button("解析链接").disabled).toBe(false);
		expect(container.querySelector('[aria-label="解析结果"]')).toBeNull();
	});

	test("解析和开始请求防重复，启动失败保留解析结果", async () => {
		let finishParse!: (value: Preview) => void;
		let failStart!: (cause: string) => void;
		const parse = mock(
			() =>
				new Promise<Preview>((resolve) => {
					finishParse = resolve;
				}),
		);
		const start = mock(
			() =>
				new Promise<string>((_, reject) => {
					failStart = reject;
				}),
		);
		await render(fake({ preview: parse, start }));
		await input("https://media.example/test.mp4");
		await submit(2);
		expect(parse).toHaveBeenCalledTimes(1);
		expect(button("正在解析").disabled).toBe(true);
		await act(async () => finishParse(preview));
		expect(
			container.querySelector('[aria-label="解析结果"]')?.textContent,
		).toContain("测试媒体.mp4");
		expect(container.querySelector("select")).toBeNull();
		await act(async () => {
			button("开始下载").click();
			button("开始下载").click();
		});
		expect(start).toHaveBeenCalledTimes(1);
		expect(start).toHaveBeenCalledWith("preview-one", "original");
		await act(async () => failStart("磁盘空间不足，请更改保存目录。"));
		expect(container.querySelector('[role="alert"]')?.textContent).toContain(
			"磁盘空间不足",
		);
		expect(container.querySelector('[aria-label="解析结果"]')).not.toBeNull();
		expect(container.querySelector<HTMLInputElement>("#source")!.value).toBe(
			"https://media.example/test.mp4",
		);
	});

	test("改变来源后不能沿用上一个解析结果", async () => {
		await render(fake());
		await input("https://media.example/one.mp4");
		await submit();
		expect(container.querySelector('[aria-label="解析结果"]')).not.toBeNull();
		await input("https://media.example/two.m3u8");
		expect(container.querySelector('[aria-label="解析结果"]')).toBeNull();
	});

	test("未知总量不伪造百分比，取消接通任务标识", async () => {
		const cancel = mock(async () => {});
		await render(
			fake({
				snapshot: async () => ({
					...snapshot,
					tasks: [
						{
							id: "pending-one",
							title: "未知长度视频",
							phase: "downloading",
							bytesReceived: 4096,
							totalBytes: null,
							progress: null,
							error: null,
							createdAt: "2026-12-13T12:00:00Z",
							fileName: null,
							durationSeconds: null,
						},
					],
				}),
				cancel,
			}),
		);
		expect(container.querySelector('[role="progressbar"]')).toBeNull();
		expect(container.textContent).toContain("4 KB");
		expect(container.textContent).toContain("正在下载");
		await act(async () => button("取消").click());
		expect(cancel).toHaveBeenCalledWith("pending-one");
	});

	test("历史内打开失败在当前弹窗显示，重新下载要求提供来源", async () => {
		const openFile = mock(async () => {
			throw "文件已移动或删除。";
		});
		await render(
			fake({
				snapshot: async () => ({
					...snapshot,
					tasks: [
						{
							id: "saved-one",
							title: "已保存视频",
							phase: "completed",
							bytesReceived: 1024,
							totalBytes: 1024,
							progress: 1,
							error: null,
							createdAt: "2026-12-13T12:00:00Z",
							fileName: "video.mp4",
							durationSeconds: 12,
						},
						{
							id: "failed-one",
							title: "上次失败视频",
							phase: "interrupted",
							bytesReceived: 100,
							totalBytes: null,
							progress: null,
							error: null,
							createdAt: "2026-12-13T11:00:00Z",
							fileName: null,
							durationSeconds: null,
						},
					],
				}),
				openFile,
			}),
		);
		await act(async () => button("历史记录").click());
		const dialog = container.querySelector<HTMLDialogElement>("dialog")!;
		expect(dialog.open).toBe(true);
		await act(async () => button("打开").click());
		expect(openFile).toHaveBeenCalledWith("saved-one");
		expect(dialog.querySelector('[role="alert"]')?.textContent).toContain(
			"文件已移动",
		);
		await act(async () => button("重新下载").click());
		expect(dialog.open).toBe(false);
		expect(container.querySelector('[role="status"]')?.textContent).toContain(
			"重新粘贴链接",
		);
	});

	test("完成项使用真实成品大小，旧历史未知时不拿接收量代替", async () => {
		const completed: Task = {
			id: "completed-one",
			title: "已完成的 HLS",
			phase: "completed",
			bytesReceived: 19_456,
			totalBytes: null,
			fileSize: 18_613,
			progress: 1,
			error: null,
			createdAt: "2026-12-14T02:00:00Z",
			fileName: "video.mp4",
			durationSeconds: 2,
		};
		const legacy = {
			...completed,
			id: "legacy-one",
			title: "旧记录",
			bytesReceived: 1024,
		};
		delete legacy.fileSize;
		await render(
			fake({
				snapshot: async () => ({
					...snapshot,
					tasks: [
						completed,
						legacy,
						{
							...completed,
							id: "unknown-one",
							title: "文件已移走",
							bytesReceived: 2048,
							fileSize: null,
						},
					],
				}),
			}),
		);
		await act(async () => button("历史记录").click());
		const rows = container.querySelectorAll(".history-body .task-row");
		expect(rows[0].querySelector(".task-meta")?.textContent).toContain(
			"18.2 KB",
		);
		expect(rows[0].querySelector(".task-meta")?.textContent).not.toContain(
			"19 KB",
		);
		expect(rows[1].querySelector(".task-meta")?.textContent).not.toContain(
			"1 KB",
		);
		expect(rows[2].querySelector(".task-meta")?.textContent).not.toContain(
			"2 KB",
		);
	});

	test("活动与失败任务继续显示网络接收量，不使用成品字段", async () => {
		const active: Task = {
			id: "downloading-one",
			title: "下载中的媒体",
			phase: "downloading",
			bytesReceived: 4096,
			totalBytes: 8192,
			fileSize: 18_613,
			progress: 0.5,
			error: null,
			createdAt: "2026-12-14T02:00:00Z",
			fileName: null,
			durationSeconds: null,
		};
		await render(
			fake({
				snapshot: async () => ({
					...snapshot,
					tasks: [
						active,
						{
							...active,
							id: "failed-one",
							title: "失败的媒体",
							phase: "failed",
						},
					],
				}),
			}),
		);
		expect(
			container.querySelector(".tasks-section .task-meta")?.textContent,
		).toContain("4 KB / 8 KB");
		await act(async () => button("历史记录").click());
		const metadata = container.querySelector(
			".history-body .task-meta",
		)?.textContent;
		expect(metadata).toContain("4 KB / 8 KB");
		expect(metadata).not.toContain("18.2 KB");
	});
});
