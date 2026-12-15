"""Where the dev scripts find the data outside the repo: FAF's Lua (`RTS_FA`)
and the Forged Alliance install (`RTS_GAME_DIR`), else the folders beside this
repo.
"""
import os
import sys

SIBLINGS = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..', '..'))
FA = os.environ.get('RTS_FA') or os.path.join(SIBLINGS, 'fa')
GAME = os.environ.get('RTS_GAME_DIR') or os.path.join(SIBLINGS, 'Supreme Commander Forged Alliance')


def require_checkout(fa):
    """`fa`, if it's a FAF checkout; otherwise exits, as an audit of a folder
    that isn't one would find nothing and look clean."""
    if not os.path.isdir(os.path.join(fa, 'engine')):
        sys.exit(f'no FAF checkout at {fa} (expected its engine/ folder): set RTS_FA to one, '
                 'such as the copy the tests cache (docs/guides/testing.md, "Game data")')
    return fa


def require_game(game):
    """`game`, if it's a Forged Alliance install; otherwise exits."""
    if not os.path.isfile(os.path.join(game, 'gamedata', 'units.scd')):
        sys.exit(f'no Forged Alliance install at {game} (expected its gamedata/units.scd): set RTS_GAME_DIR to it')
    return game
