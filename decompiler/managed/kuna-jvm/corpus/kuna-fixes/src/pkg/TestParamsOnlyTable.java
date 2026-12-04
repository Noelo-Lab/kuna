package pkg;

public class TestParamsOnlyTable {
   interface Seq<T> extends Iterable<T> {
      T at(int index);

      boolean isEmpty();
   }

   interface Index<K, V> {
      V lookup(K key);
   }

   interface Cache {
      String getName();
   }

   interface Sink {
      void take(Integer value);
   }

   interface Names {
      void add(String name);
   }

   private Names names;

   protected Seq<? extends Cache> loadCaches() {
      return null;
   }

   public void initialize(String prefix) {
      Seq<? extends Cache> caches = this.loadCaches();
      for (Cache cache : caches) {
         this.names.add(prefix + cache.getName());
      }
   }

   public int count(Seq<String> items, Sink sink) {
      int mode = 0;
      if (items.isEmpty()) {
         mode = 1;
      }
      sink.take(mode);
      int total = 0;
      for (String item : items) {
         total += item.length();
      }
      return total;
   }

   public <T extends Comparable<T>> T max(Seq<T> values) {
      T best = null;
      for (T v : values) {
         if (best == null || v.compareTo(best) > 0) {
            best = v;
         }
      }
      return best;
   }

   public String first(Index<String, Seq<String>> index, String key) {
      Seq<String> hits = index.lookup(key);
      return hits.at(0).trim();
   }
}
