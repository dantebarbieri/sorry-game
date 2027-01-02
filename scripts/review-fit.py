"""Reproduce one-game calibration from review_samples (docs/calibration.md)."""

import argparse
import json
import math
from pathlib import Path

import numpy as np

MODEL = Path(__file__).resolve().parents[1] / 'sorry-core/src/review/performance.json'
TRAIN = 11
OFFICIAL = [1500, 1499, 1434, 1418, 1382, 1340, 1147, 912]


def ratings(path):
    # Only the four-player Play Out pool (row 30) supplies training labels.
    # Three other rows measure Grandmaster separately under its supported rules.
    wins = {n: np.zeros((15, 15)) for n in (0, 12, 24, 30)}
    with path.open() as games:
        for line in games:
            cell, game, *seats = map(int, line.split(','))
            table = list(zip(seats[::2], seats[1::2]))
            for a, x in table:
                if game % 3 == 0 and a < TRAIN:
                    continue
                for b, y in table:
                    # Standard only orders the winner relative to the other seats.
                    if x != y:
                        wins[cell][a, b] += x < y
                        if a >= TRAIN:
                            wins[cell][b, a] += x > y

    # Bradley-Terry on observed pairwise rankings. Greedy anchors the fit.
    # Only the test strategies can move in comparisons with the test pool.
    result = np.zeros((36, 15))
    for cell, w in wins.items():
        z = result[cell]
        total = w + w.T
        for _ in range(30):
            p = 1 / (1 + np.exp(z - z[:, None]))
            v = total * p * (1 - p)
            residual = w - total * p
            h = v[:TRAIN, :TRAIN]
            info = np.diag(h.sum(1) + 1 / 8) - h
            grad = residual[:TRAIN, :TRAIN].sum(1) - z[:TRAIN] / 8
            step = np.zeros_like(z)
            step[1:TRAIN] = np.linalg.solve(info[1:, 1:], grad[1:])
            step[TRAIN:] = ((residual.sum(1) - z / 8) / (v.sum(1) + 1 / 8))[TRAIN:]
            z += step
            if np.max(abs(step)) < 1e-10:
                break
        else:
            raise ValueError('placement fit did not converge')
    result = 1500 + result * (math.sqrt(2) * 25 / 6 * 40)
    result[:, :14] = result[30, :14].copy()
    result[:, :8] = OFFICIAL
    return result


def predict(rows, profiles):
    x = rows[:, None, 6:]
    mean = np.array([p['mean'] for p in profiles])
    var = np.array([p['variance'] for p in profiles])
    distance = (((x - mean) ** 2) / var).sum(2)
    weights = np.exp(-0.23 * distance - 0.20 * np.log(var).sum(1))
    rating = weights @ [p['rating'] for p in profiles] / weights.sum(1)
    return np.floor(rating + 0.5), distance.min(1)


def fit(labels, train, intervals):
    rows = [train[train[:, 2] == b, 6:] for b in range(TRAIN)]
    assert min(map(len, rows)) >= 100 and sum(map(len, rows)) == len(train)
    variances = np.stack([r.var(0) for r in rows])
    pooled = np.average(variances, weights=list(map(len, rows)), axis=0)
    variances = 0.45 * variances + 0.55 * pooled
    assert (variances > 0).all()
    profiles = [{'rating': round(float(labels[i]), 5), 'mean': r.mean(0).round(8).tolist(),
                 'variance': variances[i].round(11).tolist()} for i, r in enumerate(rows)]
    estimates, distances = predict(intervals, profiles)
    limit = round(float(np.quantile(distances, 0.995, method='higher')), 6)
    errors = abs(estimates - labels[intervals[:, 2].astype(int)])
    radius = math.ceil(np.quantile(errors[distances <= limit], 0.975, method='higher'))
    return {'limit': limit, 'radius': max(100, radius), 'profiles': profiles}


def validate(rows, labels):
    cells, _, bots = rows[:, :3].astype(int).T
    fits = json.loads(MODEL.read_text())
    assert len(fits) == 36
    for i, model in enumerate(fits):
        group = rows[cells == i]
        p, d = predict(group, model['profiles'])
        expected = p[:, None] + np.array([0, -model['radius'], model['radius']])
        expected[d > model['limit']] = 0
        np.testing.assert_array_equal(group[:, 3:6], expected)
    y = labels[cells, bots]
    ok = rows[:, 3] > 0
    for name, mask in [('all', ok), ('extra', (bots >= TRAIN) & (bots < 14)),
                       ('Grandmaster', bots == 14), *((str(n), cells == n) for n in range(36))]:
        k = mask & ok
        error = rows[k, 3] - y[k]
        coverage = ((rows[k, 4] <= y[k]) & (y[k] <= rows[k, 5])).mean()
        print(f'{name:11} {k.sum():6} MAE {abs(error).mean():.2f} '
              f'RMSE {np.sqrt((error**2).mean()):.2f} bias {error.mean():+.2f} '
              f'coverage {coverage:.2%}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--validate', action='store_true')
    args = parser.parse_args()
    folder = args.directory
    labels = ratings(folder / 'ratings.csv')
    if args.validate:
        validate(np.loadtxt(folder / 'test.csv', delimiter=','), labels)
        return
    train = np.loadtxt(folder / 'train.csv', delimiter=',')
    intervals = np.loadtxt(folder / 'intervals.csv', delimiter=',')
    fits = [fit(labels[n], train[train[:, 0] == n], intervals[intervals[:, 0] == n])
            for n in range(36)]
    text = json.dumps(fits, allow_nan=False).replace('}, {', '},\n{')
    MODEL.write_text(text + '\n')


if __name__ == '__main__':
    main()
