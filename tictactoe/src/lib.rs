//! Tic-tac-toe against a person: they play X and move first, the bot plays O.
//!
//! `reply` searches the whole game tree (negamax), so O never loses; the test
//! `o_never_loses_any_game` plays every line X can choose and is the claim a proof will replace.
//! A board travels inside Discord's button ids, so `decode` reads one strictly and `play` checks
//! every move again: the bot holds no state between clicks.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cell {
    Empty,
    X,
    O,
}

pub type Board = [Cell; 9];

pub const EMPTY: Board = [Cell::Empty; 9];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Playing,
    XWins,
    OWins,
    Draw,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MoveError {
    OffBoard,
    Taken,
    GameOver,
    NotXsTurn,
}

const LINES: [[usize; 3]; 8] = [
    [0, 1, 2],
    [3, 4, 5],
    [6, 7, 8],
    [0, 3, 6],
    [1, 4, 7],
    [2, 5, 8],
    [0, 4, 8],
    [2, 4, 6],
];

pub fn outcome(board: &Board) -> Outcome {
    let mut i = 0;
    while i < 8 {
        let line = LINES[i];
        let first = board[line[0]];
        if first != Cell::Empty && first == board[line[1]] && first == board[line[2]] {
            return if first == Cell::X { Outcome::XWins } else { Outcome::OWins };
        }
        i += 1;
    }
    if count(board, Cell::Empty) == 0 {
        return Outcome::Draw;
    }
    Outcome::Playing
}

fn count(board: &Board, wanted: Cell) -> usize {
    let mut found = 0;
    let mut i = 0;
    while i < 9 {
        if board[i] == wanted {
            found += 1;
        }
        i += 1;
    }
    found
}

/// X's move. X moves first, so it is X's turn exactly when the two counts are equal.
pub fn play(board: &Board, cell: usize) -> Result<Board, MoveError> {
    if cell >= 9 {
        return Err(MoveError::OffBoard);
    }
    if outcome(board) != Outcome::Playing {
        return Err(MoveError::GameOver);
    }
    if count(board, Cell::X) != count(board, Cell::O) {
        return Err(MoveError::NotXsTurn);
    }
    if board[cell] != Cell::Empty {
        return Err(MoveError::Taken);
    }
    let mut next = *board;
    next[cell] = Cell::X;
    Ok(next)
}

/// O's answer, or None once the game is over. Of moves that score the same it takes the lowest
/// cell, so the bot always plays the same game against the same moves.
pub fn reply(board: &Board) -> Option<usize> {
    if outcome(board) != Outcome::Playing {
        return None;
    }
    let mut work = *board;
    let mut best_cell = 9;
    let mut best_score = i32::MIN;
    let mut cell = 0;
    while cell < 9 {
        if work[cell] == Cell::Empty {
            work[cell] = Cell::O;
            let score = -negamax(&mut work, Cell::X, 1);
            work[cell] = Cell::Empty;
            if score > best_score {
                best_score = score;
                best_cell = cell;
            }
        }
        cell += 1;
    }
    if best_cell == 9 {
        return None;
    }
    Some(best_cell)
}

// The score for `turn`, the side about to move. A win found sooner scores higher, so O takes a
// win at once and puts off a loss it cannot avoid.
fn negamax(board: &mut Board, turn: Cell, depth: i32) -> i32 {
    match outcome(board) {
        Outcome::XWins | Outcome::OWins => return -(10 - depth),
        Outcome::Draw => return 0,
        Outcome::Playing => {}
    }
    let other = if turn == Cell::X { Cell::O } else { Cell::X };
    let mut best = i32::MIN;
    let mut cell = 0;
    while cell < 9 {
        if board[cell] == Cell::Empty {
            board[cell] = turn;
            let score = -negamax(board, other, depth + 1);
            board[cell] = Cell::Empty;
            if score > best {
                best = score;
            }
        }
        cell += 1;
    }
    best
}

pub fn encode(board: &Board) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < 9 {
        out.push(match board[i] {
            Cell::Empty => '_',
            Cell::X => 'X',
            Cell::O => 'O',
        });
        i += 1;
    }
    out
}

pub fn decode(text: &str) -> Option<Board> {
    let bytes = text.as_bytes();
    if bytes.len() != 9 {
        return None;
    }
    let mut board = EMPTY;
    let mut i = 0;
    while i < 9 {
        board[i] = match bytes[i] {
            b'_' => Cell::Empty,
            b'X' => Cell::X,
            b'O' => Cell::O,
            _ => return None,
        };
        i += 1;
    }
    Some(board)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(text: &str) -> Board {
        decode(text).unwrap()
    }

    // Every game X can play from `start`, O answering with `reply`; returns how many games ended.
    fn every_game(start: Board) -> usize {
        let mut games = 0;
        let mut cell = 0;
        while cell < 9 {
            if let Ok(mut next) = play(&start, cell) {
                match outcome(&next) {
                    Outcome::XWins => panic!("X won: {}", encode(&next)),
                    Outcome::Draw => games += 1,
                    Outcome::OWins => panic!("O won on X's move: {}", encode(&next)),
                    Outcome::Playing => {
                        let answer = reply(&next).unwrap();
                        next[answer] = Cell::O;
                        match outcome(&next) {
                            Outcome::Playing => games += every_game(next),
                            Outcome::XWins => panic!("X won after O's move: {}", encode(&next)),
                            _ => games += 1,
                        }
                    }
                }
            }
            cell += 1;
        }
        games
    }

    #[test]
    fn o_never_loses_any_game() {
        let games = every_game(EMPTY);
        assert!(games > 0);
    }

    #[test]
    fn takes_a_win_before_blocking() {
        assert_eq!(reply(&board("XX_OO_X__")), Some(5));
    }

    #[test]
    fn blocks_a_threat() {
        assert_eq!(reply(&board("XX__O____")), Some(2));
    }

    #[test]
    fn answers_a_corner_opening_from_the_centre() {
        assert_eq!(reply(&board("X________")), Some(4));
    }

    #[test]
    fn reads_the_end_of_a_game() {
        assert_eq!(outcome(&board("XXXOO____")), Outcome::XWins);
        assert_eq!(outcome(&board("XO_XO____")), Outcome::Playing);
        assert_eq!(outcome(&board("O__XO_XXO")), Outcome::OWins);
        assert_eq!(outcome(&board("XOXXOOOXX")), Outcome::Draw);
        assert_eq!(reply(&board("XOXXOOOXX")), None);
    }

    #[test]
    fn refuses_a_move_it_must_not_take() {
        assert_eq!(play(&EMPTY, 9), Err(MoveError::OffBoard));
        assert_eq!(play(&board("X___O____"), 0), Err(MoveError::Taken));
        assert_eq!(play(&board("X________"), 1), Err(MoveError::NotXsTurn));
        assert_eq!(play(&board("O__XO_XXO"), 1), Err(MoveError::GameOver));
    }

    #[test]
    fn reads_only_a_well_formed_board() {
        let sample = board("XO_______");
        assert_eq!(decode(&encode(&sample)), Some(sample));
        assert_eq!(decode("XO______"), None);
        assert_eq!(decode("XO________"), None);
        assert_eq!(decode("XO_____x_"), None);
        assert_eq!(decode("XO_____é"), None);
    }
}
