import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export { invoke, isTauri, listen };

export type AgentState = 'running' | 'waiting_input' | 'waiting_approval' | 'exited';
export interface TerminalState { id: number; state: AgentState; exit_code: number | null }
export interface TerminalOutput { start: number; end: number; bytes: number[] }
export interface TerminalChunk extends TerminalOutput { id: number }

export const stateNames: Record<AgentState, string> = {
  running: '运行中', waiting_input: '等待输入', waiting_approval: '等待审批', exited: '已退出',
};
