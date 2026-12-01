//! Obliczenia numeryczne zgodne bit w bit (na ile sie da) z numpy, ktorego
//! uzywala wersja Python: suma parami (np.sum / np.mean na tablicy 1-D),
//! mediana, percentyl (metoda "linear"), odchylenie standardowe (ddof=0).
//! Dzieki temu nagrania wzorcowe z tests/data daja te same progi i decyzje.

/// Suma jak numpy (pairwise_sum dla ciaglej tablicy 1-D).
pub fn pairwise_sum(a: &[f64]) -> f64 {
    let n = a.len();
    if n < 8 {
        let mut res = 0.0;
        for &x in a {
            res += x;
        }
        res
    } else if n <= 128 {
        let mut r = [0.0f64; 8];
        r.copy_from_slice(&a[..8]);
        let end = n - n % 8;
        let mut i = 8;
        while i < end {
            for j in 0..8 {
                r[j] += a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise_sum(&a[..n2]) + pairwise_sum(&a[n2..])
    }
}

/// np.mean na tablicy 1-D (NaN dla pustej).
pub fn mean(a: &[f64]) -> f64 {
    pairwise_sum(a) / a.len() as f64
}

/// Srednia kazdej kolumny (np.mean(axis=0) dla macierzy wiersze x kolumny):
/// suma po wierszach po kolei.
pub fn column_mean(rows: &[&[f64]]) -> Vec<f64> {
    let n = rows.len();
    let m = rows.first().map_or(0, |r| r.len());
    let mut acc = vec![0.0f64; m];
    for row in rows {
        for (a, x) in acc.iter_mut().zip(row.iter()) {
            *a += *x;
        }
    }
    for a in acc.iter_mut() {
        *a /= n as f64;
    }
    acc
}

/// Odchylenie standardowe kazdej kolumny (np.std(axis=0), ddof=0).
pub fn column_std(rows: &[&[f64]]) -> Vec<f64> {
    let n = rows.len();
    let mean = column_mean(rows);
    let mut acc = vec![0.0f64; mean.len()];
    for row in rows {
        for j in 0..acc.len() {
            let d = row[j] - mean[j];
            acc[j] += d * d;
        }
    }
    acc.iter().map(|s| (s / n as f64).sqrt()).collect()
}

fn sort(values: &mut [f64]) {
    values.sort_by(|a, b| a.total_cmp(b));
}

/// Mediana (np.median): nieparzysta liczba - srodkowy element, parzysta -
/// srednia dwoch srodkowych.
pub fn median(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    median_in_place(&mut v)
}

fn median_in_place(v: &mut [f64]) -> f64 {
    let n = v.len();
    if n == 0 {
        return f64::NAN;
    }
    sort(v);
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// Mediana kazdej kolumny (np.median(axis=0)).
pub fn column_median(rows: &[&[f64]]) -> Vec<f64> {
    let m = rows.first().map_or(0, |r| r.len());
    let mut col = Vec::with_capacity(rows.len());
    (0..m)
        .map(|j| {
            col.clear();
            col.extend(rows.iter().map(|r| r[j]));
            median_in_place(&mut col)
        })
        .collect()
}

/// np.percentile(values, q) z domyslna metoda "linear" (numpy 2.x).
pub fn percentile(values: &[f64], q: f64) -> f64 {
    let n = values.len();
    if n == 0 {
        return f64::NAN;
    }
    let mut v = values.to_vec();
    sort(&mut v);
    let q = q / 100.0;
    let virtual_index = (n - 1) as f64 * q;
    let (prev, next) = if virtual_index >= (n - 1) as f64 {
        (n - 1, n - 1)
    } else if virtual_index < 0.0 {
        (0, 0)
    } else {
        let p = virtual_index.floor() as usize;
        (p, (p + 1).min(n - 1))
    };
    let gamma = virtual_index - prev as f64;
    let (a, b) = (v[prev], v[next]);
    let diff = b - a;
    if gamma >= 0.5 {
        b - diff * (1.0 - gamma)
    } else {
        a + diff * gamma
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairwise_matches_simple_sum_for_small() {
        assert_eq!(pairwise_sum(&[1.0, 2.0, 3.0]), 6.0);
        let a: Vec<f64> = (0..300).map(|i| i as f64).collect();
        assert_eq!(pairwise_sum(&a), (0..300).sum::<i32>() as f64);
    }

    #[test]
    fn median_and_percentile() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0, 5.0], 50.0), 3.0);
        assert!((percentile(&[0.0, 10.0], 99.0) - 9.9).abs() < 1e-12);
        assert_eq!(percentile(&[7.0], 99.0), 7.0);
    }

    #[test]
    fn column_stats() {
        let r1 = [1.0, 2.0];
        let r2 = [3.0, 6.0];
        let rows: Vec<&[f64]> = vec![&r1, &r2];
        assert_eq!(column_mean(&rows), vec![2.0, 4.0]);
        assert_eq!(column_std(&rows), vec![1.0, 2.0]);
        assert_eq!(column_median(&rows), vec![2.0, 4.0]);
    }
}
