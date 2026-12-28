// Which board renderer to use. 2D is the default: it is easier to read and
// needs no WebGL. The choice is remembered per browser.

const STORAGE_KEY = 'sorry:board-view';

export type BoardViewMode = '2d' | '3d';

function load(): BoardViewMode {
	if (typeof localStorage === 'undefined') return '2d';
	return localStorage.getItem(STORAGE_KEY) === '3d' ? '3d' : '2d';
}

let mode = $state<BoardViewMode>(load());

export const boardView = {
	get mode() {
		return mode;
	},
	setMode(next: BoardViewMode) {
		mode = next;
		if (typeof localStorage !== 'undefined') localStorage.setItem(STORAGE_KEY, next);
	}
};
