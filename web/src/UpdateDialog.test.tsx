import "./test-setup";
import { afterEach, describe, expect, mock, test } from "bun:test";
import { act } from "react";
import type { Root } from "react-dom/client";
import { App } from "./App";
import { UpdateDialog } from "./UpdateDialog";
import type { Bridge } from "./bridge";
import type { UpdateBridge, UpdateSnapshot } from "./update-bridge";

const { createRoot } = await import("react-dom/client");
let root: Root | null = null;
let container: HTMLDivElement;

const idle: UpdateSnapshot = {
	currentVersion: "0.1.0",
	phase: "idle",
	version: null,
	notes: null,
	downloadedBytes: 0,
	totalBytes: null,
	message: null,
};
const available: UpdateSnapshot = {
	...idle,
	phase: "available",
	version: "0.2.0",
	notes: "改进下载恢复\n<script>不会执行这段文字</script>",
};

function updater(overrides: Partial<UpdateBridge> = {}): UpdateBridge {
	return {
		snapshot: async () => structuredClone(idle),
		check: async () => structuredClone(idle),
		install: async () => structuredClone(idle),
		...overrides,
	};
}

async function renderDialog(source: UpdateBridge) {
	container = document.createElement("div");
	document.body.append(container);
	const onClose = mock(() => root?.render(null));
	await act(async () => {
		root = createRoot(container);
		root.render(<UpdateDialog source={source} onClose={onClose} />);
	});
	return { onClose };
}

function button(label: string): HTMLButtonElement {
	const result = Array.from(container.querySelectorAll("button")).find(
		(item) =>
			item.textContent?.trim() === label ||
			item.getAttribute("aria-label") === label,
	);
	if (!result) throw new Error(`找不到按钮：${label}`);
	return result;
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	container?.remove();
});

describe("版本更新", () => {
	test("入口按需请求状态，关闭后停止轮询", async () => {
		const read = mock(async () => structuredClone(idle));
		const downloadSource: Bridge = {
			snapshot: async () => ({
				folderLabel: "下载",
				tools: { ffmpeg: true, ffprobe: true },
				tasks: [],
			}),
			preview: async () => {
				throw "未使用";
			},
			start: async () => {
				throw "未使用";
			},
			cancel: async () => {},
			chooseFolder: async () => {
				throw "未使用";
			},
			openFile: async () => {},
			revealFile: async () => {},
		};
		container = document.createElement("div");
		document.body.append(container);
		await act(async () => {
			root = createRoot(container);
			root.render(
				<App
					source={downloadSource}
					updateSource={updater({ snapshot: read })}
				/>,
			);
		});
		expect(read).toHaveBeenCalledTimes(0);
		await act(async () => button("版本更新").click());
		expect(read).toHaveBeenCalledTimes(1);
		expect(container.querySelector('[role="status"]')?.textContent).toBe("");
		await act(async () => button("关闭版本更新").click());
		expect(
			container.querySelector('[aria-labelledby="update-title"]'),
		).toBeNull();
		await act(async () => new Promise((resolve) => setTimeout(resolve, 1050)));
		expect(read).toHaveBeenCalledTimes(1);
		expect(document.activeElement).toBe(button("版本更新"));
	});

	test("生产签名缺失如实显示未配置，不冒充最新版", async () => {
		const check = mock(async () => structuredClone(idle));
		const install = mock(async () => structuredClone(idle));
		await renderDialog(
			updater({
				snapshot: async () => ({
					...idle,
					phase: "unconfigured",
					message: "缺少生产更新签名公钥，当前不能检查或安装更新。",
				}),
				check,
				install,
			}),
		);
		expect(container.textContent).toContain("当前版本");
		expect(container.textContent).toContain("0.1.0");
		expect(container.querySelector('[role="status"]')?.textContent).toBe(
			"缺少生产更新签名公钥，当前不能检查或安装更新。",
		);
		expect(container.textContent).not.toContain("当前已是最新版本");
		expect(container.querySelector(".button.primary")).toBeNull();
		expect(check).toHaveBeenCalledTimes(0);
		expect(install).toHaveBeenCalledTimes(0);
	});

	test.each([
		{
			phase: "upToDate" as const,
			message: "已是最新版本",
			redundant: "当前已是最新版本",
		},
		{
			phase: "downloading" as const,
			message: "更新包已下载，正在验证签名",
			redundant: "正在下载更新",
		},
	])("真实状态只呈现一次：$phase", async ({ phase, message, redundant }) => {
		await renderDialog(
			updater({ snapshot: async () => ({ ...idle, phase, message }) }),
		);
		expect(container.querySelector('[role="status"]')?.textContent).toBe(message);
		expect(container.textContent).not.toContain(redundant);
		expect(container.textContent?.split(message).length).toBe(2);
	});

	test.each([
		"隔离更新验收：更新包签名校验失败，未安装；本地下载仍可使用",
		"更新服务返回未识别的错误，请重新启动应用后重试",
	])("后端错误与恢复说明完整保留：%s", async (message) => {
		await renderDialog(
			updater({
				snapshot: async () => ({ ...available, phase: "failed", message }),
			}),
		);
		expect(container.querySelector('[role="status"]')?.textContent).toBe(message);
		expect(container.textContent).toContain("0.2.0");
		expect(button("重新检查").disabled).toBe(false);
	});

	test("检查失败保留候选版本和纯文本说明，允许重新检查", async () => {
		let state = structuredClone(available);
		const check = mock(async () => {
			state = { ...state, phase: "failed", message: "更新源暂时不可用。" };
			throw "连接失败，请稍后重新检查。";
		});
		await renderDialog(
			updater({ snapshot: async () => structuredClone(state), check }),
		);
		expect(container.querySelector("script")).toBeNull();
		expect(container.textContent).toContain(
			"<script>不会执行这段文字</script>",
		);
		await act(async () => button("重新检查").click());
		expect(check).toHaveBeenCalledTimes(1);
		expect(container.querySelector('[role="alert"]')?.textContent).toContain(
			"连接失败",
		);
		expect(container.querySelector('[role="status"]')?.textContent).toBe(
			"更新源暂时不可用。",
		);
		expect(container.textContent).toContain("0.2.0");
		expect(container.textContent).toContain("改进下载恢复");
		expect(button("重新检查").disabled).toBe(false);
		expect(container.querySelectorAll(".button.primary").length).toBe(1);
	});

	test.each(["", "隔离更新验收："])(
		"下载任务阻止更新时只告警一次，保留验收标记：%s",
		async (prefix) => {
			let state = structuredClone(available);
			const reason = "请等待下载任务结束，或取消任务后再更新";
			const install = mock(async () => {
				// 与后端相同：保持可用版本，将拒绝原因写入快照并返回错误。
				state = { ...state, message: `${prefix}${reason}` };
				throw reason;
			});
			await renderDialog(
				updater({ snapshot: async () => structuredClone(state), install }),
			);
			await act(async () => button("更新并重启").click());
			expect(install).toHaveBeenCalledTimes(1);
			expect(container.querySelectorAll('[role="alert"]').length).toBe(1);
			expect(container.querySelector('[role="alert"]')?.textContent).toBe(
				`${prefix}${reason}`,
			);
			expect(container.textContent?.split(reason).length).toBe(2);
			expect(container.querySelector('[role="status"]')?.textContent).toBe("");
			expect(container.textContent).toContain("0.2.0");
			expect(button("更新并重启").disabled).toBe(false);
			expect(button("重新检查").disabled).toBe(false);
		},
	);

	test("操作和状态读取分别失败时保留两条不同错误", async () => {
		let snapshotReads = 0;
		await renderDialog(
			updater({
				snapshot: async () => {
					if (snapshotReads++ === 0) return structuredClone(available);
					throw "无法读取更新状态，请稍后重试";
				},
				install: async () => {
					throw "更新命令连接中断，请重试";
				},
			}),
		);
		await act(async () => button("更新并重启").click());
		expect(
			Array.from(container.querySelectorAll('[role="alert"]')).map(
				(element) => element.textContent,
			),
		).toEqual(["更新命令连接中断，请重试", "无法读取更新状态，请稍后重试"]);
		expect(container.querySelector('[role="status"]')?.textContent).toBe(
			"发现新版本",
		);
		expect(container.textContent).toContain("0.2.0");
	});

	test("未知下载总量只显示字节，忙碌时不能再次安装", async () => {
		const install = mock(async () => structuredClone(idle));
		await renderDialog(
			updater({
				snapshot: async () => ({
					...available,
					phase: "downloading",
					downloadedBytes: 2048,
					totalBytes: null,
				}),
				install,
			}),
		);
		expect(container.textContent).toContain("2 KB");
		expect(container.querySelector('[aria-label="更新下载进度"]')).toBeNull();
		expect(button("正在下载").disabled).toBe(true);
		await act(async () => button("正在下载").click());
		expect(install).toHaveBeenCalledTimes(0);
		expect(container.textContent).toContain("关闭此窗口不会中止更新");
	});

	test("更新防重复，轮询显示安装阶段，关闭不取消已发出的安装", async () => {
		let state = structuredClone(available);
		let finish!: (value: UpdateSnapshot) => void;
		const install = mock(
			() =>
				new Promise<UpdateSnapshot>((resolve) => {
					finish = resolve;
				}),
		);
		const { onClose } = await renderDialog(
			updater({ snapshot: async () => structuredClone(state), install }),
		);
		await act(async () => {
			button("更新并重启").click();
			button("更新并重启").click();
		});
		expect(install).toHaveBeenCalledTimes(1);
		expect(button("正在准备更新").disabled).toBe(true);
		state = {
			...state,
			phase: "installing",
			downloadedBytes: 4096,
			totalBytes: 4096,
		};
		await act(async () => new Promise((resolve) => setTimeout(resolve, 1050)));
		expect(container.textContent).toContain("正在安装更新");
		expect(button("正在安装").disabled).toBe(true);
		await act(async () => button("关闭版本更新").click());
		expect(onClose).toHaveBeenCalledTimes(1);
		expect(container.querySelector("dialog")).toBeNull();
		await act(async () => finish({ ...state, phase: "restarting" }));
		expect(install).toHaveBeenCalledTimes(1);
	});

	test("重启状态只反馈真实阶段，不显示完成占位", async () => {
		await renderDialog(
			updater({
				snapshot: async () => ({ ...available, phase: "restarting" }),
			}),
		);
		expect(container.textContent).toContain("正在重启应用");
		expect(button("正在重启").disabled).toBe(true);
		expect(container.textContent).not.toContain("更新成功");
	});
});
