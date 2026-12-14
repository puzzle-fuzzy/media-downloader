import { LoaderCircle, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { bytes, errorText } from "./format";
import {
	type UpdateBridge,
	type UpdatePhase,
	type UpdateSnapshot,
	updateBridge,
} from "./update-bridge";

const busyPhases: ReadonlySet<UpdatePhase> = new Set([
	"checking",
	"downloading",
	"installing",
	"restarting",
]);

const statusText: Record<UpdatePhase, string | null> = {
	unconfigured: "生产更新签名或更新源尚未配置，当前无法检查或安装更新。",
	idle: null,
	checking: "正在检查更新",
	upToDate: "当前已是最新版本",
	available: "发现新版本",
	downloading: "正在下载更新",
	installing: "正在安装更新",
	restarting: "正在重启应用",
	failed: "更新未完成",
};

export function UpdateDialog({
	source: api = updateBridge,
	onClose,
}: {
	source?: UpdateBridge;
	onClose: () => void;
}) {
	const dialog = useRef<HTMLDialogElement>(null);
	const alive = useRef(false);
	const closed = useRef(false);
	const revision = useRef(0);
	const actionLock = useRef(false);
	const [snapshot, setSnapshot] = useState<UpdateSnapshot | null>(null);
	const [pollError, setPollError] = useState<string | null>(null);
	const [actionError, setActionError] = useState<string | null>(null);
	const [pending, setPending] = useState<"check" | "install" | null>(null);

	const refresh = useCallback(async () => {
		const identity = ++revision.current;
		try {
			const next = await api.snapshot();
			if (alive.current && identity === revision.current) {
				setSnapshot(next);
				setPollError(null);
			}
		} catch (cause) {
			if (alive.current && identity === revision.current)
				setPollError(errorText(cause));
		}
	}, [api]);

	useEffect(() => {
		alive.current = true;
		closed.current = false;
		const element = dialog.current;
		if (element && !element.open) element.showModal();
		let active = true;
		let timeout: ReturnType<typeof setTimeout>;
		const poll = async () => {
			await refresh();
			if (active) timeout = setTimeout(poll, 1000);
		};
		void poll();
		return () => {
			active = false;
			alive.current = false;
			closed.current = true;
			revision.current += 1;
			clearTimeout(timeout);
			if (element?.open) element.close();
		};
	}, [refresh]);

	const finishedClosing = () => {
		if (closed.current) return;
		closed.current = true;
		onClose();
	};

	const close = () => {
		// 这里只关闭界面。后端已开始的下载、安装与重启继续按真实状态运行。
		if (dialog.current?.open) dialog.current.close();
		else finishedClosing();
	};

	const run = async (action: "check" | "install") => {
		if (actionLock.current || (snapshot && busyPhases.has(snapshot.phase)))
			return;
		actionLock.current = true;
		revision.current += 1;
		setPending(action);
		setActionError(null);
		setPollError(null);
		try {
			const next = await api[action]();
			if (alive.current) {
				revision.current += 1;
				setSnapshot(next);
			}
		} catch (cause) {
			if (alive.current) setActionError(errorText(cause));
		} finally {
			actionLock.current = false;
			if (alive.current) {
				setPending(null);
				void refresh();
			}
		}
	};

	const phase = snapshot?.phase;
	// 后端消息包含真实子阶段、失败恢复和隔离验收标记，直接作为状态显示。
	const status = snapshot?.message?.trim() || (phase ? statusText[phase] : null);
	const errors = [
		...new Set(
			[actionError, pollError]
				.filter((message): message is string => message !== null)
				.map((message) =>
					status === `隔离更新验收：${message}` ? status : message,
				),
		),
	];
	// 同一拒绝原因会同时来自命令返回和快照，只以告警呈现一次。
	const visibleStatus = status && errors.includes(status) ? null : status;
	const hasError = errors.length > 0;
	const busy = Boolean(pending || (phase && busyPhases.has(phase)));
	const downloading = phase === "downloading";
	const total = snapshot?.totalBytes;
	const percentage =
		downloading &&
		typeof total === "number" &&
		Number.isFinite(total) &&
		total > 0 &&
		snapshot
			? Math.min(
					100,
					Math.max(0, Math.round((snapshot.downloadedBytes / total) * 100)),
				)
			: null;
	const actionLabel =
		phase === "restarting"
			? "正在重启"
			: phase === "installing"
				? "正在安装"
				: phase === "downloading"
					? "正在下载"
					: phase === "checking" || pending === "check"
						? "正在检查"
						: pending === "install"
							? "正在准备更新"
							: phase === "available"
								? "更新并重启"
								: phase === "failed" || hasError
									? "重新检查"
									: "检查更新";

	return (
		<dialog
			ref={dialog}
			className="history-dialog update-dialog"
			aria-labelledby="update-title"
			onClose={finishedClosing}
			onCancel={(event) => {
				event.preventDefault();
				close();
			}}
			onClick={(event) => {
				if (event.target === event.currentTarget) close();
			}}
		>
			<div className="dialog-content">
				<header className="dialog-header">
					<h2 id="update-title">版本更新</h2>
					<button
						className="icon-button"
						aria-label="关闭版本更新"
						onClick={close}
					>
						<X size={18} aria-hidden="true" />
					</button>
				</header>
				<div className="update-body">
					{snapshot ? (
						<>
							<dl className="update-versions">
								<div>
									<dt>当前版本</dt>
									<dd>{snapshot.currentVersion}</dd>
								</div>
								{snapshot.version && (
									<div>
										<dt>可用版本</dt>
										<dd>{snapshot.version}</dd>
									</div>
								)}
							</dl>
							<p className="update-status" role="status">
								{busy && visibleStatus && (
									<LoaderCircle size={16} aria-hidden="true" className="spin" />
								)}
								{visibleStatus}
							</p>
							{downloading && (
								<div className="update-download">
									<p className="muted">
										{bytes(snapshot.downloadedBytes)}
										{typeof total === "number" && total > 0
											? ` / ${bytes(total)}`
											: ""}
									</p>
									{percentage !== null && (
										<div
											className="progress-track"
											role="progressbar"
											aria-label="更新下载进度"
											aria-valuemin={0}
											aria-valuemax={100}
											aria-valuenow={percentage}
										>
											<div style={{ width: `${percentage}%` }} />
										</div>
									)}
								</div>
							)}
							{(phase === "downloading" || phase === "installing") && (
								<p className="muted update-background-note">
									关闭此窗口不会中止更新。
								</p>
							)}
							{snapshot.notes && (
								<section
									className="update-notes"
									aria-labelledby="update-notes-title"
								>
									<h3 id="update-notes-title">发行说明</h3>
									<p>{snapshot.notes}</p>
								</section>
							)}
						</>
					) : (
						<p className="update-status" role="status">
							{hasError ? "暂时无法读取更新状态" : "正在读取更新状态…"}
						</p>
					)}
					{errors.map((message) => (
						<p className="message error" role="alert" key={message}>
							{message}
						</p>
					))}
				</div>
				{phase !== "unconfigured" && (
					<footer className="update-footer">
						{phase === "available" && !busy && (
							<button
								className="button secondary"
								onClick={() => void run("check")}
							>
								重新检查
							</button>
						)}
						<button
							className="button primary"
							disabled={busy || (!snapshot && !hasError)}
							onClick={() =>
								void run(phase === "available" ? "install" : "check")
							}
						>
							{busy && (
								<LoaderCircle size={15} aria-hidden="true" className="spin" />
							)}
							{actionLabel}
						</button>
					</footer>
				)}
			</div>
		</dialog>
	);
}
