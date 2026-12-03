package main

import (
	"context"
	"encoding/json"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
)

func TestLibraryCatalogAndSeeking(t *testing.T) {
	dir := t.TempDir()
	for k, v := range map[string]string{
		"notes.chart": "[Song]\nName = Fallback\n[ExpertSingle]\n0 = N 0 0\n",
		"song.ini":    "[song]\nartist = Test Artist\nname = Range Test\n",
		"song.ogg":    "0123456789", "other.txt": "not a song asset",
	} {
		if err := os.WriteFile(filepath.Join(dir, k), []byte(v), 0600); err != nil {
			t.Fatal(err)
		}
	}
	h, n, err := library(context.Background(), dir, t.TempDir(), 2)
	if err != nil || n != 1 {
		t.Fatalf("library: %v, count %d", err, n)
	}
	get := func(method, path, br string) *httptest.ResponseRecorder {
		t.Helper()
		req := httptest.NewRequest(method, path, nil)
		if br != "" {
			req.Header.Set("Range", br)
		}
		w := httptest.NewRecorder()
		h.ServeHTTP(w, req)
		return w
	}
	var list []song
	if err = json.Unmarshal(get("GET", "/v1/catalog.json", "").Body.Bytes(), &list); err != nil || len(list) != 1 {
		t.Fatal("invalid catalog", err)
	}
	headCatalog := get("HEAD", "/v1/catalog.json", "")
	if headCatalog.Code != 200 || headCatalog.Body.Len() != 0 || headCatalog.Header().Get("Content-Length") == "" {
		t.Fatalf("unexpected HEAD catalog response: code=%d body=%d cl=%q",
			headCatalog.Code, headCatalog.Body.Len(), headCatalog.Header().Get("Content-Length"))
	}
	s := list[0]
	if s.Title != "Test Artist — Range Test" || s.Chart != "chart" || s.Audio != "ogg" {
		t.Fatal(s)
	}
	base := "/v1/songs/" + s.ID + "/"
	res := get("GET", base+"audio.ogg", "bytes=3-6")
	if res.Code != 206 || res.Body.String() != "3456" || res.Header().Get("Content-Range") != "bytes 3-6/10" {
		t.Fatal(res)
	}
	if get("HEAD", base+"notes.chart", "").Code != 200 || get("GET", base+"other.txt", "").Code != 404 || get("POST", base+"audio.ogg", "").Code != 405 {
		t.Fatal("unexpected asset access")
	}
}

func TestLibrarySkipsFailedMixAndSortsCaseInsensitively(t *testing.T) {
	dir := t.TempDir()
	good1 := filepath.Join(dir, "z-song")
	good2 := filepath.Join(dir, "a-song")
	broken := filepath.Join(dir, "broken-mix")
	for _, d := range []string{good1, good2, broken} {
		if err := os.Mkdir(d, 0700); err != nil {
			t.Fatal(err)
		}
	}
	_ = os.WriteFile(filepath.Join(good1, "notes.chart"), []byte("[Song]\nName = alpha\n"), 0600)
	_ = os.WriteFile(filepath.Join(good1, "song.ogg"), []byte("ok"), 0600)

	_ = os.WriteFile(filepath.Join(good2, "notes.chart"), []byte("[Song]\nName = Beta\n"), 0600)
	_ = os.WriteFile(filepath.Join(good2, "song.ogg"), []byte("ok"), 0600)

	// Two corrupt stems trigger ffmpeg failure; server should skip it rather than aborting.
	_ = os.WriteFile(filepath.Join(broken, "notes.chart"), []byte("[Song]\nName = Broken\n"), 0600)
	_ = os.WriteFile(filepath.Join(broken, "song.ogg"), []byte("not audio"), 0600)
	_ = os.WriteFile(filepath.Join(broken, "guitar.ogg"), []byte("not audio"), 0600)

	h, n, err := library(context.Background(), dir, t.TempDir(), 2)
	if err != nil {
		t.Fatalf("library should skip broken mix, got error: %v", err)
	}
	if n != 2 {
		t.Fatalf("expected 2 valid songs, got %d", n)
	}
	req := httptest.NewRequest("GET", "/v1/catalog.json", nil)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	var list []song
	if err := json.Unmarshal(w.Body.Bytes(), &list); err != nil {
		t.Fatal(err)
	}
	if len(list) != 2 || list[0].Title != "alpha" || list[1].Title != "Beta" {
		t.Fatalf("unexpected catalog order: %+v", list)
	}
}
