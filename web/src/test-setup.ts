import { GlobalRegistrator } from "@happy-dom/global-registrator";

GlobalRegistrator.register();
Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
	value: true,
	writable: true,
});

// Happy DOM 没有浏览器的顶层层叠与系统焦点实现；组件测试只核对弹窗内状态。
if (!HTMLDialogElement.prototype.showModal) {
	HTMLDialogElement.prototype.showModal = function () {
		this.open = true;
	};
}
if (!HTMLDialogElement.prototype.close) {
	HTMLDialogElement.prototype.close = function () {
		this.open = false;
		this.dispatchEvent(new Event("close"));
	};
}
