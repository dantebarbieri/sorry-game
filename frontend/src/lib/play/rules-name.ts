// Rules names, mirroring `RulesName` in `sorry-core/src/rules.rs`: a base
// (`Standard` or `PlayOut`) plus `+Grudges<n>` when players hold `n` cards.

export const MAX_HAND_SIZE = 5;
export const SUGGESTED_HAND_SIZE = 3;

export interface RulesParts {
	base: string;
	/** 0 when each card is played as it is drawn. */
	handSize: number;
}

export function parseRules(name: string): RulesParts {
	const [base, size] = name.split('+Grudges');
	return { base, handSize: size ? Number(size) : 0 };
}

export function rulesName({ base, handSize }: RulesParts): string {
	return handSize > 0 ? `${base}+Grudges${handSize}` : base;
}

export function baseLabel(base: string): string {
	return base === 'PlayOut' ? 'Play Out' : base;
}

export function rulesLabel(name: string): string {
	const { base, handSize } = parseRules(name);
	return handSize > 0 ? `${baseLabel(base)} · Holding Grudges (${handSize})` : baseLabel(base);
}
