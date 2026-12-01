# klakier-metastore

Serwer bazy danych z API z [`interface/dbmsInterface.yaml`](../../interface/dbmsInterface.yaml)
nad formatem plików z projektu 2. Metastore tłumaczy tabele i kolumny na pliki `.klk` i przechowuje to tłumaczenie między uruchomieniami.

## Uruchomienie

### Docker

```sh
make docker        # obraz isbd-mimuw-db:latest
make docker-run    # serwer na localhost:7777
```

`make docker-run` to:

```sh
docker run --rm -it -p 7777:7777 \
  -v $(pwd)/tests/data:/data:ro \        # pliki CSV do COPY
  -v klakier-data:/var/lib/klakier \     # stan bazy: metastore.json + pliki .klk
  isbd-mimuw-db:latest
```

Zmienne Makefile'a: `HOST_PORT` (port na hoście), `CSV_DIR`, `DB_VOLUME`, np.
  `make docker-run HOST_PORT=8080 CSV_DIR=~/csv`.

### Lokalnie

```sh
make                                              # cargo build --release
DATA_DIR=/tmp/klk-data PORT=7777 cargo run --release
```

| Zmienna    | Domyślnie        | Znaczenie                                        |
|------------|------------------|--------------------------------------------------|
| `PORT`     | `7777`           | port HTTP                                        |
| `DATA_DIR` | `metastore_data` | katalog na `metastore.json` i pliki `.klk`       |

## Interpretacje i (możliwe) odstępstwa od specyfikacji

- **`destinationColumns`**: Musi zawierać każdą kolumnę tabeli dokładnie raz, bo nie mamy wartości NULL w projekcie 2. Jeśli liczba kolumn w .csv jest większa niż w tabeli pominąć da się tylko kolumny z końca pliku.
- **Bez `destinationColumns`** każdy wiersz musi mieć dokładnie tyle pól, ile tabela kolumn.
- **Typ `BOOLEAN` w tabelach**: LogicalColumnType ma tylko `INT64` i `VARCHAR`, ale wyniki mogą zawierać kolumny boolowskie.
- **`rowLimit`** ujemny = 400.
- **Pusty CSV** (brak wierszy danych) = FAILED.
- **Błędy I/O** = 500

## Ograniczenia

- Uszkodzony `metastore.json` uniemozliwia wystartowanie serwera.

## Testy

```sh
make test    # unit testy: metastore, planista, COPY, SELECT
make pit     # testy end-to-end (tests/pit.rs) żywym serwerze
```

`make pit` buduje obraz, uruchamia osobny kontener (`klakier-pit`, port 17777, własny wolumen, `tests/data` jako `/data`), puszcza testy przez HTTP i zawsze sprząta kontener i wolumen.
