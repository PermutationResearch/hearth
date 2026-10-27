import json
import random
import sizes
import slug

slug_cases = {
    'Crème brûlée': 'creme-brulee',
    'São\u00a0Paulo': 'sao-paulo',
    'Straße': 'strasse',
    'ﬁancée': 'fiancee',
    '\tAlpha___Beta\n': 'alpha-beta',
    ' -- /.*_ ': '',
    'A' * 10000: 'a' * 10000,
}
for text, expected in slug_cases.items():
    assert slug.slugify(text) == expected, repr(text[:80])

rng = random.Random(1729)
roundtrips = 0
for unit, binary_power in [('B', 0), ('KiB', 10), ('MiB', 20), ('GiB', 30)]:
    scale = 10 ** binary_power
    multiplier = 2 ** binary_power
    for _ in range(30):
        expected = rng.getrandbits(100)
        coefficient = expected * scale // multiplier
        whole, fraction = divmod(coefficient, scale)
        number = (str(whole) + '.' + str(fraction).zfill(binary_power)
                  if binary_power else str(whole))
        assert sizes.parse_size('  ' + number + ' ' + unit.swapcase() + '  ') == expected
        roundtrips += 1

for text, expected in {
    '9007199254740993 B': 9007199254740993,
    '12345678901234567890123456789012345678901234567890 B': 12345678901234567890123456789012345678901234567890,
    '0.125 KiB': 128,
    '0.0009765625 KiB': 1,
    '0001.50 KiB': 1536,
}.items():
    assert sizes.parse_size(text) == expected, text

malformed = ['-1 B', 'Infinity', '3MB', '1 KiB trailing', '0.1 B',
             '0.1 KiB', '0.000000000000000000000000000001 GiB', '']
for text in malformed:
    try:
        sizes.parse_size(text)
    except ValueError:
        pass
    else:
        raise AssertionError('expected ValueError for ' + repr(text))

print(json.dumps({'slug_cases': len(slug_cases), 'exact_size_roundtrips': roundtrips,
                  'explicit_exact_sizes': 5, 'malformed_sizes': len(malformed),
                  'random_seed': 1729, 'result': 'passed'}))
