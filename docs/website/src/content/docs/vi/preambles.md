---
title: "Chỉ dẫn mở đầu"
description: "Áp dụng chỉ dẫn dùng lại được theo dự án, trình thực thi, tác nhân hoặc thẻ, và chọn các chỉ dẫn mở đầu Script có sẵn của Garcon."
---

Chỉ dẫn mở đầu là các chỉ dẫn dùng lại được, áp dụng ở các ranh giới hội thoại. Hãy dùng chúng cho quy ước dự án, tiêu chí đánh giá hoặc giao thức lệnh của bộ điều khiển thay vì dán cùng phần thiết lập vào mọi tác vụ.

## Tạo và phạm vi áp dụng {#create-and-scope}

Mở **Chỉ dẫn mở đầu** từ menu Thao tác khác của thanh bên. Chọn **Tạo mới > Markdown** cho văn bản hoặc **Tạo mới > Python** cho tập lệnh. Nhập tiêu đề và viết chỉ dẫn trong trình soạn thảo. Trong **Cài đặt**, chọn phạm vi rồi bật chế độ tự động dùng trong cuộc trò chuyện mới để xem bộ lọc tác nhân và thẻ. Quy tắc đường dẫn bao gồm trình thực thi, vì cùng tên thư mục trên hai máy tính khác nhau không phải cùng một dự án.

Bộ lọc tác nhân và thẻ thu hẹp các mặc định tự động. Lựa chọn thủ công vẫn tuân theo phạm vi dự án và trình thực thi. Chỉ bao gồm thư mục con khi quy tắc thật sự cần áp dụng cho chúng. Sắp xếp lại các mục khi thứ tự chỉ dẫn quan trọng. Hãy giữ mỗi chỉ dẫn mở đầu tập trung vào một mục đích để người đọc hiểu tác dụng của nó trước khi chọn.

## Chọn chỉ dẫn {#select-instructions}

Cuộc trò chuyện mới tự xác định các chỉ dẫn mặc định phù hợp dựa trên trình thực thi, dự án, tác nhân và thẻ của nó. Để tự chọn, hãy mở bảng chọn chỉ dẫn mở đầu trong **Cuộc trò chuyện mới**, thêm các mục theo thứ tự bạn muốn và chọn **Áp dụng**. Với cuộc trò chuyện đã có, hãy chọn **Thao tác khác > Cấu hình chỉ dẫn mở đầu**, sửa lựa chọn theo thứ tự rồi lưu. Thay đổi áp dụng cho tin nhắn tiếp theo, kể cả khi gửi bằng Ctrl+Enter. Các mục bị thiếu hoặc ngoài phạm vi vẫn hiển thị ở trạng thái không khả dụng thay vì âm thầm biến thành chỉ dẫn mở đầu khác.

Nhập `/s <alias>` để thêm tập lệnh theo đúng bí danh của nó, không phân biệt hoa thường (`/s AMP` cũng tìm thấy `amp`). `/s` không bao giờ khớp theo tiêu đề hay tiền tố `garcon-`. Nếu không có tập lệnh hoặc đoạn mẫu nào có đúng bí danh đó, cửa sổ chọn đoạn mẫu mở ra với phần văn bản bạn đã nhập làm từ khóa tìm kiếm. Thêm các tập lệnh khác theo thứ tự bạn muốn. Chúng được thêm vào cuộc trò chuyện khi bạn gửi tin nhắn, đưa vào hàng đợi hoặc điều hướng lượt hiện tại. Xóa một chỉ dẫn mở đầu đang có hiệu lực trong **Cuộc trò chuyện này** để thay đổi lựa chọn ngay lập tức.

Các ranh giới áp dụng gồm cuộc trò chuyện mới, fork, cuộc trò chuyện tiếp nối, chuyển tác nhân và thay đổi lựa chọn có chủ đích. Chỉ dẫn mở đầu không bị chèn mù quáng vào trước mọi tin nhắn, và việc sửa chỉ dẫn mở đầu không viết lại các dòng bản ghi hội thoại trước đó.

Lệnh bắt đầu từ CLI nhận nhiều lần `--preamble <uuid>` hoặc `--no-preamble`. Không truyền tùy chọn thì dùng mặc định. Khi tạo cuộc trò chuyện con qua CLI, cuộc trò chuyện con không kế thừa lựa chọn chỉ dẫn mở đầu của cuộc trò chuyện mẹ.

## Các chỉ dẫn mở đầu kèm theo {#shipped-preambles}

Garcon cài các chỉ dẫn mở đầu Python chuyên biệt cùng máy chủ. Chúng bị tắt theo mặc định, nên hãy chọn rõ cho một cuộc trò chuyện hoặc bật làm mặc định tự động:

| Chỉ dẫn mở đầu | Bí danh | Mục đích |
| --- | --- | --- |
| `Script: all calls` | — | Hiện các lệnh gọi được phép cho cuộc trò chuyện này và quy tắc Script hiện tại của nó. Mục này luôn chỉ chọn thủ công. |
| `Script: garcon-captain` | `captain` | Tìm, kiểm tra, tổ chức và điều phối cuộc trò chuyện. |
| `Script: garcon-agent` | `agent` | Bắt đầu, tiếp tục và giám sát cuộc trò chuyện độc lập. |
| `Script: garcon-task` | `task` | Ủy quyền và giám sát các cuộc trò chuyện con trực tiếp. |
| `Script: garcon-message` | `message` | Gửi tin nhắn giữa các cuộc trò chuyện. |
| `Script: garcon-schedule` | `schedule` | Đặt lịch prompt cho cuộc trò chuyện hiện tại. |
| `Script: garcon-ticket` | `ticket` | Truy vấn và thay đổi ticket lâu dài. |
| `Script: garcon-amp` | `amp` | Tra cứu Oracle, Finder, Librarian và Reporter trong các cuộc trò chuyện con riêng. |
| `Script: garcon-manager` | `manager` | Dẫn dắt một nhóm cuộc trò chuyện con lâu dài với nhãn và hồ sơ. |
| `Script: garcon-workflow` | `workflow` | Viết, lưu và bắt đầu quy trình, xử lý câu hỏi và xem lại kết quả. |

Các mục kèm theo có dấu **Tích hợp sẵn** và theo phiên bản Garcon đã cài. Bí danh của tập lệnh là một cài đặt tùy chọn giống bật/tắt và phạm vi: đổi hoặc xóa nó vẫn giữ dấu **Tích hợp sẵn** và được giữ lại qua khởi động lại và cập nhật. Trường trống nghĩa là tập lệnh không có tên. Bí danh phải là duy nhất giữa các đoạn mẫu và chỉ dẫn mở đầu, kể cả những mục đã tắt hoặc bị lỗi; một tên bạn chọn bị trùng sẽ bị từ chối kèm tên chủ sở hữu. Nếu tên kèm theo đã được đoạn mẫu hoặc chỉ dẫn mở đầu của bạn dùng, tập lệnh đó sẽ không có tên và được tìm theo tiêu đề. Đổi tiêu đề hoặc mã nguồn Python của tập lệnh biến nó thành bản sao của riêng bạn dưới cùng ID. Dùng **Khôi phục chỉ dẫn mở đầu tích hợp sẵn** ở cuối danh sách để khôi phục các mục đã xóa hoặc thay lại tiêu đề và mã nguồn đã bị sửa trong khi giữ bí danh. Các mục đã xóa trở lại ở trạng thái tắt với phạm vi kèm theo. Các mục đã sửa giữ nguyên các cài đặt khác. Việc khôi phục không bao giờ thay đổi lựa chọn đã lưu của cuộc trò chuyện, nên ID đã xóa sẽ dùng lại được khi được khôi phục.

Lệnh XML và lệnh gọi Python dùng chung [quy tắc Script](/vi/permissions/#script-rules).

Để chia sẻ hàm của bạn, chọn **Tạo mới > Nhập tệp .py**. Garcon kiểm tra tập lệnh khi bạn chỉnh sửa. Kiểm tra mã nguồn và mở **Xem trước các nhóm** để xem chỉ dẫn và các hàm có thể gọi của từng vai trò trước khi lưu. Hãy chọn đúng nhóm cho từng cuộc trò chuyện. Một nhóm không cấp bất kỳ quyền nào. Xem [hướng dẫn chỉ dẫn mở đầu Python](https://github.com/cfal/garcon/blob/main/docs/garcon-script-preambles.md).

## Biến và giới hạn {#variables-and-limits}

Biến runtime gồm `{{chat_id}}`, `{{current_date}}` và `{{current_date_local}}`. Ngày dùng định dạng `YYYY-MM-DD`; ngày địa phương nghĩa là múi giờ của bộ điều khiển. Đầu vào trong hàng đợi giữ mốc thời gian nhập của nó thay vì bị viết lại khi chạy.

Một chỉ dẫn mở đầu bị giới hạn 32.000 ký tự và tổng khi áp dụng bị giới hạn 64.000 ký tự. Tránh chứa thông tin bí mật trong chỉ dẫn áp dụng toàn cục. Bí danh tùy chọn cho phép bạn chèn chỉ dẫn mở đầu văn bản dưới dạng văn bản có thể chỉnh sửa hoặc chọn tập lệnh theo đúng bí danh; xem [đoạn mẫu](/vi/snippets/).
