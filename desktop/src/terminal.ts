import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import { invoke, type TerminalChunk, type TerminalOutput } from './native.ts';
import { TerminalStream } from './workbench.ts';

// 黑曜石 16 色：和界面同一套语义色（珊瑚红、鼠尾草绿、香槟金、电靛紫），在 #09090b 上都够亮。
const theme = {
  background: '#09090b', foreground: '#e6e3ee', cursor: '#d9cebe', cursorAccent: '#09090b',
  selectionBackground: '#4c3d99', selectionForeground: '#ffffff', selectionInactiveBackground: '#2e2a44',
  black: '#24222d', red: '#f28a85', green: '#a7c2ac', yellow: '#d9cebe',
  blue: '#8f93f6', magenta: '#b79cf9', cyan: '#8fc7cf', white: '#c9c4d2',
  brightBlack: '#8a8598', brightRed: '#ffaaa5', brightGreen: '#c3dcc8', brightYellow: '#efe6d8',
  brightBlue: '#b1b5ff', brightMagenta: '#d3c7ff', brightCyan: '#b5e1e6', brightWhite: '#ffffff',
};

export class TerminalPane {
  // 行高保持 1：DOM 渲染下行高大于 1 会把 TUI 的制表符竖线拉断；透气感交给内边距（见 style.css 的 #terminal .xterm）。
  private readonly xterm = new Terminal({
    cursorBlink: true, fontSize: 13, scrollback: 3000, minimumContrastRatio: 4.5,
    fontFamily: '"SFMono-Regular", Consolas, "Liberation Mono", monospace',
    theme,
  });
  private readonly fit = new FitAddon();
  private readonly element: HTMLElement;
  private readonly stream: TerminalStream;
  private selected?: number;
  private shown = false;
  private refocus = false;
  private fitFrame?: number;
  private lastSize = '';
  private input = Promise.resolve();

  constructor(element: HTMLElement, onError: (message: unknown) => void) {
    this.element = element;
    this.stream = new TerminalStream({
      read: (id, offset) => invoke<TerminalOutput>('terminal_read', { id, offset }),
      write: (bytes) => new Promise<void>((resolve) => this.xterm.write(bytes, resolve)),
      reset: (rolledOver) => {
        this.xterm.reset();
        if (rolledOver) this.xterm.writeln('〔窗口离开期间，较早的终端历史已滚动〕');
      },
      closed: () => { onError('终端连接暂时中断，正在续读。'); },
    });
    this.xterm.loadAddon(this.fit);
    this.xterm.open(element);
    this.xterm.textarea!.tabIndex = -1;
    element.addEventListener('keydown', (event) => {
      if (event.target === element && event.key === 'Enter' && this.selected !== undefined) {
        event.preventDefault();
        this.xterm.focus();
      }
    });
    this.xterm.attachCustomKeyEventHandler((event) => {
      if (event.type !== 'keydown' || event.key !== 'Escape' || !event.shiftKey) return true;
      element.focus();
      return false;
    });
    this.xterm.onData((input) => {
      const id = this.selected;
      if (id === undefined) return;
      this.input = this.input
        .then(() => invoke<void>('terminal_input', { id, input }))
        .catch(onError);
    });
    new ResizeObserver(() => this.resize()).observe(element);
  }

  /** 标记原生事件流已接管终端输出，立即停止空闲定时轮询。 */
  setEventDriven(enabled: boolean) {
    this.stream.setEventDriven(enabled);
  }

  reconnect() {
    this.stream.reconnect();
  }

  /** 接收后端 terminal-output 微批推送帧；非当前可见终端忽略以保留 offset 供切回时追平。 */
  push(chunk: TerminalChunk) {
    this.stream.push(chunk);
  }

  show(shown: boolean) {
    if (this.shown === shown) return;
    // 正在终端里打字时被收起：再展开要把光标还回去。
    if (!shown) this.refocus = this.element.contains(document.activeElement) && document.activeElement !== this.element;
    this.shown = shown;
    if (shown) this.resize();
    this.stream.show(shown);
  }

  select(id?: number) {
    if (this.selected === id) return;
    this.selected = id;
    if (id === undefined) this.refocus = false;
    if (this.shown) this.resize();
    this.stream.select(id);
  }

  /** 鼠标点进终端视图或会话后直接可输入；键盘用户仍按 Enter 进入，不被抢焦点。 */
  focus() {
    if (!this.shown || this.selected === undefined) return;
    this.refocus = true;
    this.resize();
  }

  // 不过渡高度，按帧合并尺寸变化；同一会话同一尺寸不反复通知 PTY。
  private resize() {
    if (!this.shown || this.fitFrame !== undefined) return;
    this.fitFrame = requestAnimationFrame(() => {
      this.fitFrame = undefined;
      if (!this.shown || !this.element.clientHeight || !this.element.clientWidth) return;
      this.fit.fit();
      const id = this.selected;
      if (id === undefined) return;
      const { cols, rows } = this.xterm;
      const key = [id, cols, rows].join(':');
      if (cols > 1 && rows > 1 && key !== this.lastSize) {
        this.lastSize = key;
        void invoke('terminal_resize', { id, cols, rows }).catch(() => {
          if (this.lastSize === key) this.lastSize = '';
        });
      }
      if (this.refocus) this.xterm.focus();
      this.refocus = false;
    });
  }
}
