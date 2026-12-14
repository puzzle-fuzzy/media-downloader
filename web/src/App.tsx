import {
	ArrowDownToLine,
	Check,
	ChevronDown,
	Clock3,
	ExternalLink,
	FileVideo2,
	Folder,
	History,
	LoaderCircle,
	RefreshCw,
	RotateCw,
	X,
} from "lucide-react";
import {
	type FormEvent,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import {
	type Bridge,
	bridge,
	type Preview,
	type Snapshot,
	type Task,
} from "./bridge";
import {
	bytes,
	duration,
	errorText,
	isHistory,
	phaseLabel,
	progress,
	received,
} from "./format";
import { UpdateDialog } from "./UpdateDialog";
import type { UpdateBridge } from "./update-bridge";

export function App({
	source: api = bridge,
	updateSource,
}: {
	source?: Bridge;
	updateSource?: UpdateBridge;
}) {
	const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
	const [loading, setLoading] = useState(true);
	const [loadError, setLoadError] = useState<string | null>(null);
	const [source, setSource] = useState("");
	const [preview, setPreview] = useState<Preview | null>(null);
	const [variantId, setVariantId] = useState("");
	const [parsing, setParsing] = useState(false);
	const [starting, setStarting] = useState(false);
	const [folderPending, setFolderPending] = useState(false);
	const [pendingTasks, setPendingTasks] = useState<Set<string>>(new Set());
	const [error, setError] = useState<string | null>(null);
	const [notice, setNotice] = useState<string | null>(null);
	const [historyOpen, setHistoryOpen] = useState(false);
	const [updateOpen, setUpdateOpen] = useState(false);
	const updateButton = useRef<HTMLButtonElement>(null);
	const mounted = useRef(false);
	const snapshotRevision = useRef(0);
	const parsingLock = useRef(false);
	const startingLock = useRef(false);
	const folderLock = useRef(false);
	const taskLocks = useRef(new Set<string>());
	const sourceInput = useRef<HTMLInputElement>(null);
	const historyButton = useRef<HTMLButtonElement>(null);
	const historyDialog = useRef<HTMLDialogElement>(null);
	const historyReturnFocus = useRef<"history" | "source">("history");
	// 来源仅留当前进程内存。重开应用后，历史的“重新下载”明确要求重新提供链接。
	const taskSources = useRef(new Map<string, string>());

	const refresh = useCallback(async () => {
		if (folderLock.current) return;
		const revision = ++snapshotRevision.current;
		try {
			const next = await api.snapshot();
			if (!mounted.current || revision !== snapshotRevision.current) return;
			setSnapshot(next);
			setLoadError(null);
		} catch (cause) {
			if (mounted.current && revision === snapshotRevision.current) {
				setLoadError(errorText(cause));
			}
		} finally {
			if (mounted.current) setLoading(false);
		}
	}, [api]);

	useEffect(() => {
		mounted.current = true;
		let active = true;
		let timeout: ReturnType<typeof setTimeout>;
		const poll = async () => {
			await refresh();
			if (active) timeout = setTimeout(poll, 1000);
		};
		void poll();
		return () => {
			active = false;
			mounted.current = false;
			snapshotRevision.current += 1;
			clearTimeout(timeout);
		};
	}, [refresh]);

	useEffect(() => {
		const dialog = historyDialog.current;
		if (!dialog) return;
		if (historyOpen && !dialog.open) dialog.showModal();
		if (!historyOpen && dialog.open) dialog.close();
	}, [historyOpen]);

	const resolve = async (value: string) => {
		if (parsingLock.current || startingLock.current) return;
		if (!value.trim()) {
			setError("请粘贴媒体链接。");
			sourceInput.current?.focus();
			return;
		}
		parsingLock.current = true;
		setParsing(true);
		setPreview(null);
		setError(null);
		setNotice(null);
		try {
			const next = await api.preview(value.trim());
			if (!mounted.current) return;
			if (next.variants.length === 0) throw "没有找到可下载的版本。";
			setPreview(next);
			setVariantId(next.variants[0].id);
		} catch (cause) {
			if (mounted.current) setError(errorText(cause));
		} finally {
			parsingLock.current = false;
			if (mounted.current) setParsing(false);
		}
	};

	const parse = (event: FormEvent) => {
		event.preventDefault();
		void resolve(source);
	};

	const start = async () => {
		if (!preview || !variantId || startingLock.current) return;
		startingLock.current = true;
		setStarting(true);
		setError(null);
		setNotice(null);
		try {
			const id = await api.start(preview.id, variantId);
			taskSources.current.set(id, source.trim());
			if (!mounted.current) return;
			setPreview(null);
			setVariantId("");
			setSource("");
			await refresh();
			sourceInput.current?.focus();
		} catch (cause) {
			if (mounted.current) setError(errorText(cause));
		} finally {
			startingLock.current = false;
			if (mounted.current) setStarting(false);
		}
	};

	const chooseFolder = async () => {
		if (folderLock.current) return;
		folderLock.current = true;
		snapshotRevision.current += 1;
		setFolderPending(true);
		setError(null);
		try {
			const next = await api.chooseFolder();
			if (mounted.current) setSnapshot(next);
		} catch (cause) {
			if (mounted.current) setError(errorText(cause));
		} finally {
			folderLock.current = false;
			if (mounted.current) setFolderPending(false);
		}
	};

	const taskAction = async (
		task: Task,
		action: "cancel" | "openFile" | "revealFile",
	) => {
		if (taskLocks.current.has(task.id)) return;
		taskLocks.current.add(task.id);
		setPendingTasks(new Set(taskLocks.current));
		setError(null);
		try {
			await api[action](task.id);
			await refresh();
		} catch (cause) {
			if (mounted.current) setError(errorText(cause));
		} finally {
			taskLocks.current.delete(task.id);
			if (mounted.current) setPendingTasks(new Set(taskLocks.current));
		}
	};

	const closeHistory = () => {
		setHistoryOpen(false);
	};

	const historyClosed = () => {
		setHistoryOpen(false);
		if (historyReturnFocus.current === "source") sourceInput.current?.focus();
		else historyButton.current?.focus();
	};

	const retry = (task: Task) => {
		if (parsingLock.current || startingLock.current) return;
		historyReturnFocus.current = "source";
		closeHistory();
		const previous = taskSources.current.get(task.id);
		setPreview(null);
		setVariantId("");
		if (previous) {
			setSource(previous);
			void resolve(previous);
		} else {
			setSource("");
			setError(null);
			setNotice("请重新粘贴链接并解析，历史记录不保存完整来源地址。");
			sourceInput.current?.focus();
		}
	};

	const tasks = snapshot?.tasks ?? [];
	const activeTasks = tasks.filter((task) => !isHistory(task));
	const historyTasks = tasks.filter(isHistory);
	const toolsReady = snapshot?.tools.ffmpeg && snapshot.tools.ffprobe;
	const previewDuration = preview ? duration(preview.durationSeconds) : null;
	const singleVariantLabel =
		preview?.variants.length === 1 && preview.variants[0].label !== "原始版本"
			? preview.variants[0].label
			: null;
	const renderTask = (task: Task) => (
		<TaskRow
			key={task.id}
			task={task}
			pending={pendingTasks.has(task.id)}
			retryDisabled={parsing || starting}
			onAction={(action) => void taskAction(task, action)}
			onRetry={() => retry(task)}
		/>
	);

	return (
		<main className="app-shell" aria-label="媒体下载">
			{loadError && (
				<div className="message load-error" role="alert">
					<p>{loadError}</p>
					<button className="button secondary" onClick={() => void refresh()}>
						重试
					</button>
				</div>
			)}

			<section
				className="download-form"
				aria-label="新建下载"
				aria-busy={parsing || starting}
			>
				<form onSubmit={parse}>
					<label className="field-label" htmlFor="source">
						媒体链接
					</label>
					<div className="source-row">
						<input
							id="source"
							ref={sourceInput}
							value={source}
							onChange={(event) => {
								setSource(event.target.value);
								setPreview(null);
								setError(null);
								setNotice(null);
							}}
							placeholder="粘贴 MP4 或点播 M3U8 链接"
							spellCheck={false}
							autoCapitalize="off"
							autoComplete="off"
							disabled={parsing || starting}
						/>
						<button
							className={`button ${preview ? "secondary" : "primary"}`}
							disabled={parsing || starting || !snapshot}
							type="submit"
						>
							{parsing && (
								<LoaderCircle size={16} aria-hidden="true" className="spin" />
							)}
							{parsing ? "正在解析" : "解析链接"}
						</button>
					</div>
				</form>

				<div className="folder-row">
					<span className="folder-caption">保存到</span>
					<button
						className="folder-picker"
						aria-label="更改保存文件夹"
						aria-describedby="save-folder"
						title={snapshot?.folderLabel}
						disabled={!snapshot || folderPending || starting}
						onClick={() => void chooseFolder()}
					>
						<Folder size={15} aria-hidden="true" />
						<span className="folder-name" id="save-folder">
							{folderPending
								? "正在选择…"
								: (snapshot?.folderLabel ?? (loading ? "正在读取…" : "暂不可用"))}
						</span>
						<ChevronDown size={13} aria-hidden="true" />
					</button>
				</div>

				{snapshot && !toolsReady && (
					<div className="message" role="status">
						未找到
						{!snapshot.tools.ffmpeg && !snapshot.tools.ffprobe
							? " FFmpeg 和 ffprobe"
							: !snapshot.tools.ffmpeg
								? " FFmpeg"
								: " ffprobe"}
						，暂时无法处理媒体。补齐工具后重新启动应用。
					</div>
				)}

				{preview && (
					<div className="preview" aria-label="解析结果">
						<FileVideo2
							size={24}
							strokeWidth={1.5}
							aria-hidden="true"
							className="preview-icon"
						/>
						<div className="preview-content">
							<p className="preview-title">{preview.title}</p>
							{(previewDuration || singleVariantLabel) && (
								<div className="preview-meta muted">
									{previewDuration && (
										<span aria-label={`时长 ${previewDuration}`}>
											{previewDuration}
										</span>
									)}
									{singleVariantLabel && <span>{singleVariantLabel}</span>}
								</div>
							)}
							{preview.variants.length > 1 ? (
								<label className="variant-field">
									版本
									<select
										value={variantId}
										onChange={(event) => setVariantId(event.target.value)}
										disabled={starting}
									>
										{preview.variants.map((variant) => (
											<option key={variant.id} value={variant.id}>
												{variant.label}
											</option>
										))}
									</select>
								</label>
							) : null}
						</div>
						<button
							className="button primary"
							disabled={starting || !toolsReady}
							onClick={() => void start()}
						>
							{starting ? (
								<LoaderCircle size={16} aria-hidden="true" className="spin" />
							) : (
								<ArrowDownToLine size={16} aria-hidden="true" />
							)}
							{starting ? "正在加入" : "开始下载"}
						</button>
					</div>
				)}

				{error && !historyOpen && (
					<p className="message error" role="alert">
						{error}
					</p>
				)}
				{notice && (
					<p className="notice" role="status">
						{notice}
					</p>
				)}
			</section>

			<section className="tasks-section" aria-labelledby="tasks-title">
				<div className="section-heading">
					<div className="section-title">
						<h2 id="tasks-title">进行中</h2>
						{activeTasks.length > 0 && (
							<span className="count">{activeTasks.length}</span>
						)}
					</div>
					<div className="task-toolbar">
						<button
							className="toolbar-button"
							ref={historyButton}
							onClick={() => {
								historyReturnFocus.current = "history";
								setError(null);
								setHistoryOpen(true);
							}}
						>
							<History size={15} aria-hidden="true" />
							历史记录
							{historyTasks.length > 0 && (
								<span className="count">{historyTasks.length}</span>
							)}
						</button>
						<button
							className="toolbar-button"
							ref={updateButton}
							onClick={() => setUpdateOpen(true)}
						>
							<RefreshCw size={14} aria-hidden="true" />
							版本更新
						</button>
					</div>
				</div>
				{loading && !snapshot ? (
					<p className="empty-state" role="status">
						正在读取下载任务…
					</p>
				) : activeTasks.length > 0 ? (
					<ul className="task-list">{activeTasks.map(renderTask)}</ul>
				) : (
					<p className="empty-state">暂无下载任务</p>
				)}
			</section>

			{updateOpen && (
				<UpdateDialog
					source={updateSource}
					onClose={() => {
						setUpdateOpen(false);
						updateButton.current?.focus();
					}}
				/>
			)}

			<dialog
				ref={historyDialog}
				className="history-dialog"
				aria-labelledby="history-title"
				onCancel={closeHistory}
				onClose={historyClosed}
				onClick={(event) => {
					if (event.target === event.currentTarget) closeHistory();
				}}
			>
				<div className="dialog-content">
					<header className="dialog-header">
						<h2 id="history-title">历史记录</h2>
						<button
							className="icon-button"
							aria-label="关闭历史记录"
							onClick={closeHistory}
						>
							<X size={18} aria-hidden="true" />
						</button>
					</header>
					<div className="history-body">
						{error && (
							<p className="message error" role="alert">
								{error}
							</p>
						)}
						{historyTasks.length > 0 ? (
							<ul className="task-list">{historyTasks.map(renderTask)}</ul>
						) : (
							<p className="empty-state">还没有下载记录</p>
						)}
					</div>
				</div>
			</dialog>
		</main>
	);
}

function TaskRow({
	task,
	pending,
	retryDisabled,
	onAction,
	onRetry,
}: {
	task: Task;
	pending: boolean;
	retryDisabled: boolean;
	onAction: (action: "cancel" | "openFile" | "revealFile") => void;
	onRetry: () => void;
}) {
	const percentage = progress(task.progress);
	const active = !isHistory(task);
	const when = new Date(task.createdAt);
	return (
		<li className="task-row">
			<div className="task-icon" aria-hidden="true">
				{task.phase === "completed" ? (
					<Check size={19} />
				) : task.phase === "queued" ? (
					<Clock3 size={19} />
				) : active ? (
					<LoaderCircle size={19} className="spin" />
				) : (
					<FileVideo2 size={19} />
				)}
			</div>
			<div className="task-content">
				<p className="task-title" title={task.title}>
					{task.title}
				</p>
				<div className="task-meta">
					<span>{phaseLabel[task.phase]}</span>
					{task.bytesReceived > 0 && (
						<span>
							{task.phase === "completed"
								? bytes(task.bytesReceived)
								: received(task)}
						</span>
					)}
					{!active && Number.isFinite(when.getTime()) && (
						<time dateTime={task.createdAt}>
							{when.toLocaleString("zh-CN", {
								month: "numeric",
								day: "numeric",
								hour: "2-digit",
								minute: "2-digit",
							})}
						</time>
					)}
				</div>
				{active && percentage !== null && (
					<div
						className="progress-track"
						role="progressbar"
						aria-label={`${task.title}进度`}
						aria-valuemin={0}
						aria-valuemax={100}
						aria-valuenow={percentage}
					>
						<div style={{ width: `${percentage}%` }} />
					</div>
				)}
				{task.error && <p className="task-error">{task.error}</p>}
			</div>
			<div className="task-actions">
				{pending ? (
					<LoaderCircle size={17} className="spin" aria-label="正在处理" />
				) : task.phase === "completed" ? (
					<>
						<button
							className="button secondary small"
							onClick={() => onAction("openFile")}
							aria-label={`打开 ${task.title}`}
						>
							<ExternalLink size={14} aria-hidden="true" />
							打开
						</button>
						<button
							className="icon-button"
							onClick={() => onAction("revealFile")}
							aria-label={`定位 ${task.title}`}
							title="在文件夹中显示"
						>
							<Folder size={16} aria-hidden="true" />
						</button>
					</>
				) : active ? (
					<button
						className="button secondary small"
						onClick={() => onAction("cancel")}
						aria-label={`取消 ${task.title}`}
					>
						取消
					</button>
				) : (
					<button
						className="button secondary small"
						onClick={onRetry}
						disabled={retryDisabled}
						aria-label={`重新下载 ${task.title}`}
					>
						<RotateCw size={14} aria-hidden="true" />
						重新下载
					</button>
				)}
			</div>
		</li>
	);
}
